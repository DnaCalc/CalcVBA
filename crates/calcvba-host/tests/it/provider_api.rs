//! The functions below use only the host API. Runtime choice is supplied at the
//! application composition edge, so the library never links a concrete backend.
use calcvba_host_api::{self as api, RuntimeProvider, SessionExt};

#[test]
fn a_workbook_can_run_a_valid_procedure_beside_one_with_a_missing_member() {
    use calcvba_host::portability::Mode;

    let _offline = calcvba_com::ComPolicyScope::enter(|_, _| Err("offline test".into()));
    let mut project = api::Project::module(
        "Main",
        r#"Option Explicit
Private entered As Long
Public Function Unaffected() As Long
    Unaffected = 42 + entered
End Function
Public Sub StaleBinding()
    Dim stale As Sheet1
    entered = 1
    stale.Range("A1").Value2 = 17
End Sub
Public Sub CallsStaleBinding()
    On Error Resume Next
    StaleBinding
    entered = 2
End Sub
"#,
    );
    // The saved Sheet1 source became detached when sheetPr/@codeName
    // changed to ProbeOther (Excel build 20625, mac1 case 15).
    project.modules.extend(
        ["Sheet1", "ProbeOther"]
            .into_iter()
            .map(|name| api::SourceModule {
                name: name.into(),
                source: "Option Explicit\n".into(),
            }),
    );
    project.references.push(api::TypeLibraryReference {
        name: "Excel".into(),
        libid: Some("00020813-0000-0000-C000-000000000046".into()),
        major: Some(1),
        minor: Some(9),
        lcid: None,
        import_library: None,
    });
    let provider = calcvba_host::provider::Provider::default()
        .with_class_modules(vec!["Sheet1".into()])
        .with_document_modules(vec![("ProbeOther".into(), "Excel.Worksheet".into())])
        .with_portability_mode(Mode::WindowsFaithful);
    for backend in [api::Backend::Interpreter, api::Backend::Jit] {
        let session = provider.load(&project, backend, api::HOST_API_ABI).unwrap();
        let good = session
            .bind("Main", "Unaffected", api::ProcedureKind::Function)
            .unwrap();
        assert_eq!(
            session.call_bound(&good, &[], 10_000).unwrap(),
            api::Variant::from_i32(42)
        );
        for name in ["StaleBinding", "CallsStaleBinding"] {
            let broken = session.bind("Main", name, api::ProcedureKind::Sub).unwrap();
            let Err(api::Error::Compile(message)) = session.call_bound(&broken, &[], 10_000) else {
                panic!("{name} should surface the deferred compile diagnostic on {backend:?}");
            };
            assert!(
                message.contains("Method or data member not found"),
                "{message}"
            );
            assert!(message.contains("Range"), "{message}");
            assert_eq!(
                session.call_bound(&good, &[], 10_000).unwrap(),
                api::Variant::from_i32(42)
            );
        }
    }
}

#[test]
fn workbook_compile_diagnostics_are_raised_when_the_invalid_entry_is_called() {
    use calcvba_host::portability::Mode;

    // mac1 case 60, Excel 16.0.20625.20174. A state marker stands in for each cell.
    let _offline = calcvba_com::ComPolicyScope::enter(|_, _| Err("offline test".into()));
    for (statement, diagnostic) in [
        (
            "Call NeedLong(wide, wide)",
            "Wrong number of arguments or invalid property assignment",
        ),
        ("Call NeedLong(narrow)", "ByRef argument type mismatch"),
        ("Call NeedLong()", "Argument not optional"),
        (
            "r.Count = 23",
            "Wrong number of arguments or invalid property assignment",
        ),
        ("Mac1UnknownVariable = 23", "Variable not defined"),
        ("Call Mac1UnknownProcedure()", "Sub or Function not defined"),
    ] {
        let mut project = api::Project::module(
            "Main",
            format!(
                r#"Option Explicit
Private marker As Long
Private Sub NeedLong(ByRef n As Long)
End Sub
Public Function Independent() As Long
    Independent = 17 + marker
End Function
Public Sub BadEntry()
    Dim wide As Long, narrow As Integer, r As Excel.Range
    marker = 99
    {statement}
End Sub
Public Sub Caller()
    On Error Resume Next
    marker = 1
    BadEntry
    marker = 2
End Sub
"#
            ),
        );
        project.modules.push(api::SourceModule {
            name: "ThisWorkbook".into(),
            source: "Option Explicit\n".into(),
        });
        project.references.push(api::TypeLibraryReference {
            name: "Excel".into(),
            libid: Some("00020813-0000-0000-C000-000000000046".into()),
            major: Some(1),
            minor: Some(9),
            lcid: None,
            import_library: None,
        });
        let provider = calcvba_host::provider::Provider::default()
            .with_document_modules(vec![("ThisWorkbook".into(), "Excel.Workbook".into())])
            .with_portability_mode(Mode::WindowsFaithful);
        for backend in [api::Backend::Interpreter, api::Backend::Jit] {
            let session = provider
                .load(&project, backend, api::HOST_API_ABI)
                .unwrap_or_else(|e| panic!("{backend:?}, {statement}: {e}"));
            let good = session
                .bind("Main", "Independent", api::ProcedureKind::Function)
                .unwrap();
            assert_eq!(
                session.call_bound(&good, &[], 10_000).unwrap().as_i32(),
                Some(17)
            );
            for name in ["BadEntry", "Caller"] {
                let bad = session.bind("Main", name, api::ProcedureKind::Sub).unwrap();
                let outcome = session.call_bound(&bad, &[], 10_000);
                let Err(api::Error::Compile(message)) = outcome else {
                    panic!("{backend:?}, {name}, {statement}: {outcome:?}");
                };
                assert!(
                    message.contains(diagnostic),
                    "{backend:?}, {statement}: {message}"
                );
                let observed = session.call_bound(&good, &[], 10_000).unwrap().as_i32();
                assert_eq!(
                    observed,
                    Some(if name == "Caller" { 18 } else { 17 }),
                    "{backend:?}, {statement}"
                );
            }
            session.reset().unwrap();
            assert_eq!(
                session.call_bound(&good, &[], 10_000).unwrap().as_i32(),
                Some(17)
            );
        }
    }
}

#[test]
fn host_compile_error_names_the_missing_member_and_its_module() {
    let _offline = calcvba_com::ComPolicyScope::enter(|_, _| Err("offline test".into()));
    let mut project = api::Project::module(
        "CheckMember",
        "Public Sub Probe()\n    Dim ws As Excel.Worksheet\n    ws.NoSuchLaneMember\nEnd Sub\n",
    );
    project.references.push(api::TypeLibraryReference {
        name: "Excel".into(),
        libid: Some("00020813-0000-0000-C000-000000000046".into()),
        major: Some(1),
        minor: Some(9),
        lcid: None,
        import_library: None,
    });
    let Err(api::Error::Compile(message)) =
        calcvba_host::provider::Provider::default().compile(&project)
    else {
        panic!("the unknown Worksheet member should fail compilation");
    };
    assert!(
        message.contains("Method or data member not found"),
        "{message}"
    );
    assert!(message.contains("NoSuchLaneMember"), "{message}");
    assert!(message.contains("CheckMember"), "{message}");
}

fn client(provider: &dyn api::RuntimeProvider, backend: api::Backend) {
    let info = provider.info();
    assert_eq!(info.host_api_abi, api::HOST_API_ABI);
    assert_eq!(info.typed_entry_abi, api::TYPED_ENTRY_ABI);
    assert!(matches!(
        provider.load(&api::Project::module("Api", "invalid"), backend, 0),
        Err(api::Error::AbiMismatch { .. })
    ));
    let source = "Option Private Module\nPublic Function Add2(ByVal x As Double, ByVal y As Double) As Double\nAdd2 = x+y\nEnd Function\nPublic Function OptionalValue(Optional ByVal x As Long = 42) As Long\nOptionalValue=x\nEnd Function\nPrivate Sub Hidden()\nEnd Sub\nPublic Sub Touch()\nEnd Sub\nPublic Property Get Size() As Long\nSize=9\nEnd Property\nPublic Property Let Size(ByVal value As Long)\nEnd Property\n";
    let project = api::Project::module("Api", source);
    let mut session = provider.load(&project, backend, api::HOST_API_ABI).unwrap();
    assert_eq!(session.procedures().len(), 6);
    assert!(session.procedures().iter().all(|p| p.option_private_module));
    let optional = session
        .procedures()
        .iter()
        .find(|p| p.name == "OptionalValue")
        .unwrap();
    assert!(optional.parameters[0].optional && !optional.parameters[0].by_ref);
    assert_eq!(optional.parameters[0].ty, api::Type::Long);
    assert_eq!(
        optional.parameters[0].default.as_ref().unwrap().as_i32(),
        Some(42)
    );
    assert!(matches!(
        session.bind("Api", "Hidden", api::ProcedureKind::Sub),
        Err(api::Error::UnknownProcedure(_))
    ));
    let hidden = session
        .bind_private("api", "hidden", api::ProcedureKind::Sub)
        .unwrap();
    assert_eq!(
        session.call_bound(&hidden, &[], 100).unwrap(),
        api::Variant::empty()
    );
    assert!(matches!(
        session.bind_private("Api", "Touch", api::ProcedureKind::Sub),
        Err(api::Error::UnknownProcedure(_))
    ));
    let touch = session
        .bind("Api", "Touch", api::ProcedureKind::Sub)
        .unwrap();
    assert_eq!(
        session.call_bound(&touch, &[], 100).unwrap(),
        api::Variant::empty()
    );
    let getter = session
        .bind("Api", "Size", api::ProcedureKind::PropertyGet)
        .unwrap();
    let getter = session.bind_typed_handle::<(), i32>(&getter).unwrap();
    assert_eq!(session.call_typed(&getter, (), 100).unwrap(), 9);
    let dynamic = session
        .bind("Api", "Add2", api::ProcedureKind::Function)
        .unwrap();
    let typed = session
        .bind_typed::<(f64, f64), f64>("Api", "Add2")
        .unwrap();
    assert_eq!(typed.generation(), dynamic.generation());
    assert_eq!(session.call_typed(&typed, (19.0, 23.0), 100).unwrap(), 42.0);
    assert_eq!(
        session
            .call_bound(
                &dynamic,
                &[api::Variant::from_f64(19.0), api::Variant::from_f64(23.0)],
                100
            )
            .unwrap()
            .as_f64(),
        Some(42.0)
    );
    let foreign = provider.load(&project, backend, api::HOST_API_ABI).unwrap();
    assert!(matches!(
        foreign.call_typed(&typed, (19.0, 23.0), 100),
        Err(api::Error::StaleHandle)
    ));
    let forged = api::BoundProcedure::from_provider((), dynamic.generation());
    assert!(matches!(
        session.call_bound(&forged, &[], 100),
        Err(api::Error::StaleHandle)
    ));
    assert!(
        session
            .reload(&api::Project::module("Api", "not VBA"))
            .is_err()
    );
    assert_eq!(session.call_typed(&typed, (19.0, 23.0), 100).unwrap(), 42.0);
    session.reset().unwrap();
    assert_eq!(session.call_typed(&typed, (19.0, 23.0), 100).unwrap(), 42.0);
    session.reload(&project).unwrap();
    assert!(matches!(
        session.call_typed(&typed, (19.0, 23.0), 100),
        Err(api::Error::StaleHandle)
    ));
    assert!(matches!(
        session.call_bound(&dynamic, &[], 100),
        Err(api::Error::StaleHandle)
    ));
    let next = session
        .bind_typed::<(f64, f64), f64>("Api", "Add2")
        .unwrap();
    assert_eq!(next.generation(), typed.generation() + 1);
    drop(foreign);
    assert_eq!(session.call_typed(&next, (20.0, 22.0), 100).unwrap(), 42.0);
}
#[test]
fn runtime_composition_supplies_the_existing_host_contract_to_an_api_only_client() {
    let provider = calcvba_host::provider::Provider::default();
    client(&provider, api::Backend::Interpreter);
    if cfg!(feature = "jit") {
        client(&provider, api::Backend::Jit);
    }
}

#[test]
fn automatic_backend_respects_platform_and_build_capability() {
    let provider = calcvba_host::provider::Provider::default();
    let expected = if cfg!(all(
        feature = "jit",
        any(
            target_os = "windows",
            target_os = "linux",
            target_os = "macos",
            target_family = "wasm"
        )
    )) {
        api::Backend::Jit
    } else {
        api::Backend::Interpreter
    };
    let selected = provider.select_backend(api::BackendPolicy::default());
    assert_eq!(selected, expected);
    client(&provider, selected);
}

#[test]
fn debugger_and_codegen_restrictions_select_vm3_before_compilation() {
    let provider = calcvba_host::provider::Provider::default();
    let project = api::Project::module(
        "Api",
        "Public Function JitDeclineMarker() As Long\nJitDeclineMarker = 42\nEnd Function\n",
    );

    for policy in [
        api::BackendPolicy::Debugging,
        api::BackendPolicy::NoCodeGeneration,
    ] {
        let selected = provider.select_backend(policy);
        assert_eq!(selected, api::Backend::Interpreter);
        let session = provider
            .load(&project, selected, api::HOST_API_ABI)
            .unwrap();
        let entry = session
            .bind_typed::<(), i32>("Api", "JitDeclineMarker")
            .unwrap();
        assert_eq!(session.call_typed(&entry, (), 100).unwrap(), 42);
    }

    let explicit_jit = provider.load(&project, api::Backend::Jit, api::HOST_API_ABI);
    if cfg!(feature = "jit") {
        assert!(matches!(
            explicit_jit,
            Err(api::Error::UnsupportedBackend(_))
        ));
    } else {
        assert!(matches!(explicit_jit, Err(api::Error::BackendUnavailable)));
    }

    let automatic = provider.select_backend(api::BackendPolicy::default());
    if automatic == api::Backend::Jit {
        assert!(matches!(
            provider.load(&project, automatic, api::HOST_API_ABI),
            Err(api::Error::UnsupportedBackend(_))
        ));
    }
}

#[test]
fn a_reentrant_call_outside_a_running_procedure_is_a_reentry_error() {
    let source = "Public Function Twice(ByVal n As Long) As Long\nTwice = n * 2\nEnd Function\n";
    for backend in [
        calcvba_host::Backend::Interpreter,
        calcvba_host::Backend::Jit,
    ] {
        let module = calcvba_host::Module::load("Api", source).unwrap();
        let session = module.prepare(backend).unwrap();
        let twice = session
            .bind("Api", "Twice", calcvba_host::ProcedureKind::Function)
            .unwrap();
        assert!(matches!(
            session.call_bound_reentrant(&twice, &[calcvba_runtime::Variant::from_i32(4)]),
            Err(calcvba_host::Error::Reentry)
        ));
        assert!(matches!(
            session.call_bound_reentrant(&twice, &[]),
            Err(calcvba_host::Error::ArgumentMismatch)
        ));
    }
}

#[test]
fn reentrant_calls_refuse_an_object_owned_by_another_session() {
    use calcvba_host::provider::Provider;
    let mut project = api::Project::module(
        "Api",
        "Public Function Make() As Object\nSet Make = New Widget\nEnd Function\nPublic Function Take(ByVal o As Object) As Long\nTake = 1\nEnd Function\n",
    );
    project.modules.push(api::SourceModule {
        name: "Widget".into(),
        source: "Public Value As Long\n".into(),
    });
    for backend in [api::Backend::Interpreter, api::Backend::Jit] {
        if backend == api::Backend::Jit && !cfg!(feature = "jit") {
            continue;
        }
        let provider = Provider::default().with_class_modules(vec!["Widget".into()]);
        let owner = provider.load(&project, backend, api::HOST_API_ABI).unwrap();
        let other = provider.load(&project, backend, api::HOST_API_ABI).unwrap();
        let make = owner
            .bind("Api", "Make", api::ProcedureKind::Function)
            .unwrap();
        let object = owner.call_bound(&make, &[], 10_000).unwrap();
        let take = other
            .bind("Api", "Take", api::ProcedureKind::Function)
            .unwrap();
        assert!(
            matches!(
                other.call_bound(&take, std::slice::from_ref(&object), 10_000),
                Err(api::Error::ArgumentMismatch)
            ),
            "{backend:?} call_bound"
        );
        assert!(
            matches!(
                other.call_bound_reentrant(&take, std::slice::from_ref(&object)),
                Err(api::Error::ArgumentMismatch)
            ),
            "{backend:?} call_bound_reentrant"
        );
    }
}

#[test]
fn a_saved_syntax_error_in_one_module_refuses_only_its_procedure() {
    use calcvba_host::portability::Mode;

    // mac1 case 69, Excel 16.0.20625: the workbook opens without a dialog, ProbeReady runs,
    // and ProbeBroken reports its compile error before its first statement.
    let _offline = calcvba_com::ComPolicyScope::enter(|_, _| Err("offline test".into()));
    for (broken, diagnostic) in [
        (
            "Public Sub ProbeBroken()\n    Marker = 99\n",
            "Expected End Sub",
        ),
        (
            "Public Sub ProbeBroken()\n    Marker = 99\n    Marker = = 1\nEnd Sub\n",
            "Syntax error",
        ),
    ] {
        let mut project = api::Project::module(
            "Main",
            "Public Marker As Long\nPublic Function ProbeReady() As Long\n    ProbeReady = 17 + Marker\nEnd Function\n",
        );
        project.modules.push(api::SourceModule {
            name: "BrokenModule".into(),
            source: broken.into(),
        });
        project.modules.push(api::SourceModule {
            name: "ThisWorkbook".into(),
            source: "Option Explicit\n".into(),
        });
        let provider = calcvba_host::provider::Provider::default()
            .with_document_modules(vec![("ThisWorkbook".into(), "Excel.Workbook".into())])
            .with_portability_mode(Mode::WindowsFaithful);
        for backend in [api::Backend::Interpreter, api::Backend::Jit] {
            let session = provider
                .load(&project, backend, api::HOST_API_ABI)
                .unwrap_or_else(|e| panic!("{backend:?}, {diagnostic}: {e}"));
            let ready = session
                .bind("Main", "ProbeReady", api::ProcedureKind::Function)
                .unwrap();
            assert_eq!(
                session.call_bound(&ready, &[], 10_000).unwrap().as_i32(),
                Some(17)
            );
            let broken = session
                .bind("BrokenModule", "ProbeBroken", api::ProcedureKind::Sub)
                .unwrap_or_else(|e| panic!("{backend:?}, {diagnostic}: {e}"));
            let outcome = session.call_bound(&broken, &[], 10_000);
            let Err(api::Error::Compile(message)) = outcome else {
                panic!("{backend:?}, {diagnostic}: {outcome:?}");
            };
            assert!(message.contains(diagnostic), "{backend:?}: {message}");
            assert_eq!(
                session.call_bound(&ready, &[], 10_000).unwrap().as_i32(),
                Some(17),
                "{backend:?}: Marker stays 0"
            );
        }
    }
}

/// A workbook project: `Main.ProbeReady` returns 17, `Bad` is the module under test and
/// `Report` is an empty module.
fn workbook_with_bad_module(bad: &str) -> (calcvba_host::provider::Provider, api::Project) {
    let mut project = api::Project::module(
        "Main",
        "Public Function ProbeReady() As Long\n    ProbeReady = 17\nEnd Function\n",
    );
    for (name, source) in [
        ("Bad", bad),
        ("Report", "\n"),
        ("ThisWorkbook", "Option Explicit\n"),
    ] {
        project.modules.push(api::SourceModule {
            name: name.into(),
            source: source.into(),
        });
    }
    let provider = calcvba_host::provider::Provider::default()
        .with_document_modules(vec![("ThisWorkbook".into(), "Excel.Workbook".into())])
        .with_portability_mode(calcvba_host::portability::Mode::WindowsFaithful);
    (provider, project)
}

#[test]
fn an_error_in_a_procedure_body_refuses_only_that_procedure() {
    // smc4 step 1 (dc-711ye), Excel 16.0.20625 with Compile On Demand: the good module's
    // function returns 7 and an error in another module's body appears when that is called.
    // The first five are Excel's cases and messages; the rest follow the same rule.
    let _offline = calcvba_com::ComPolicyScope::enter(|_, _| Err("offline test".into()));
    let array_call = "Sub NeedDouble(x() As Double)\nEnd Sub\nPublic Sub Probe()\n    Dim V As Variant\n    NeedDouble V\nEnd Sub\n";
    for (bad, diagnostic) in [
        (
            "Public Sub Probe()\n    Report = 42\nEnd Sub\n",
            "Expected variable or procedure, not module",
        ),
        (
            array_call,
            "Type mismatch: array or user-defined type expected",
        ),
        (
            "Public Sub Probe()\n    With Application\nEnd Sub\n",
            "Expected End With",
        ),
        (
            "Public Sub Probe()\n    If True Then\nEnd Sub\n",
            "Block If without End If",
        ),
        ("Public Sub Probe()", "Expected End Sub"),
        (
            "Public Sub Probe()\n    GoTo Nowhere\nEnd Sub\n",
            "Label not defined",
        ),
        ("Public Sub Probe()\nA:\nA:\nEnd Sub\n", "duplicate label"),
        (
            "Public Sub Probe()\n    Dim a As Long\n    Dim a As Long\nEnd Sub\n",
            "Duplicate declaration in current scope",
        ),
        (
            "Public Sub Probe()\n    Dim a(3) As Long, b(3) As Long\n    a = b\nEnd Sub\n",
            "Can't assign to array",
        ),
        (
            "Public Sub Probe()\n    Debug.Print Me.Name\nEnd Sub\n",
            "Invalid use of Me keyword",
        ),
        (
            "Public Sub Probe()\n    Dim i As Long, c As New Collection\n    For Each i In c\n    Next\nEnd Sub\n",
            "For Each control variable must be Variant or Object",
        ),
        // A line after a procedure's end belongs to that procedure (a143eb2b..., Sheet1;
        // Excel 16.0.20625: the procedure after the line and the other modules run).
        (
            "Public Sub Probe()\nEnd Sub\n    Range(\"B25\").Select\nPublic Function Next1()\n    Next1 = 2\nEnd Function\n",
            "Invalid outside procedure",
        ),
        (
            "Public Sub Probe()\nEnd Sub\nend.\n",
            "Invalid outside procedure",
        ),
    ] {
        let (provider, project) = workbook_with_bad_module(bad);
        for backend in [api::Backend::Interpreter, api::Backend::Jit] {
            let session = provider
                .load(&project, backend, api::HOST_API_ABI)
                .unwrap_or_else(|e| panic!("{backend:?}, {diagnostic}: {e}"));
            let ready = session
                .bind("Main", "ProbeReady", api::ProcedureKind::Function)
                .unwrap();
            let broken = session
                .bind("Bad", "Probe", api::ProcedureKind::Sub)
                .unwrap_or_else(|e| panic!("{backend:?}, {diagnostic}: {e}"));
            for _ in 0..2 {
                assert_eq!(
                    session.call_bound(&ready, &[], 10_000).unwrap().as_i32(),
                    Some(17)
                );
                let outcome = session.call_bound(&broken, &[], 10_000);
                let Err(api::Error::Compile(message)) = outcome else {
                    panic!("{backend:?}, {diagnostic}: {outcome:?}");
                };
                assert!(message.contains(diagnostic), "{backend:?}: {message}");
            }
        }
    }
}

#[test]
fn a_line_after_a_procedure_refuses_that_procedure_and_not_the_next() {
    // Excel 16.0.20625, a stray statement between A and B: A reports "Compile error" when it
    // runs; B, the other modules' UDFs and their macros return their values.
    let _offline = calcvba_com::ComPolicyScope::enter(|_, _| Err("offline test".into()));
    let (provider, project) = workbook_with_bad_module(
        "Public Function A() As Long\n    A = 1\nEnd Function\n    Range(\"B25\").Select\nPublic Function B() As Long\n    B = 2\nEnd Function\n",
    );
    for backend in [api::Backend::Interpreter, api::Backend::Jit] {
        let session = provider
            .load(&project, backend, api::HOST_API_ABI)
            .unwrap_or_else(|e| panic!("{backend:?}: {e}"));
        let call = |name: &str| {
            let bound = session
                .bind("Bad", name, api::ProcedureKind::Function)
                .unwrap();
            session.call_bound(&bound, &[], 10_000)
        };
        assert_eq!(call("B").unwrap().as_i32(), Some(2), "{backend:?}");
        let outcome = call("A");
        let Err(api::Error::Compile(message)) = &outcome else {
            panic!("{backend:?}: {outcome:?}");
        };
        assert!(message.contains("Invalid outside procedure"), "{message}");
    }
}

#[test]
fn an_error_outside_every_procedure_body_stops_the_project() {
    // smc4 cases d-func and d-begin, Excel 16.0.20625: no macro of the project runs, the
    // good module's included.
    let _offline = calcvba_com::ComPolicyScope::enter(|_, _| Err("offline test".into()));
    for (bad, diagnostic) in [
        (
            "Public Function Probe(String s)\nEnd Function\n",
            "Expected: ",
        ),
        ("begin\nend.\n", "Invalid outside procedure"),
        (
            "    Range(\"B25\").Select\nPublic Sub Probe()\nEnd Sub\n",
            "Invalid outside procedure",
        ),
    ] {
        let (provider, project) = workbook_with_bad_module(bad);
        let Err(error) = provider.load(&project, api::Backend::Interpreter, api::HOST_API_ABI)
        else {
            panic!("{diagnostic}: the project loaded");
        };
        assert!(error.to_string().contains(diagnostic), "{error}");
    }
}

#[test]
fn module_level_declarations_and_directives_are_not_statements() {
    let (provider, project) = workbook_with_bad_module(
        "Attribute VB_Name = \"Bad\"\nOption Explicit\nOption Base 1\nDefLng A-C\nRem a remark\n' another\nPublic X As Long: Private Y As Long\nGlobal Z As Long\nPrivate Const K = 2\nPrivate Type T\n    F As Long\nEnd Type\nPrivate Enum E\n    One\nEnd Enum\n#If VBA7 Then\nPrivate W As LongPtr\n#End If\nPublic Sub Probe()\nEnd Sub\n",
    );
    provider
        .load(&project, api::Backend::Interpreter, api::HOST_API_ABI)
        .unwrap_or_else(|e| panic!("{e}"));
}
