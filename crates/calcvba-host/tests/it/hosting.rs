use calcvba_host::{Backend, Error, Module, ProcedureKind};
use calcvba_runtime::Variant;

fn backends() -> Vec<Backend> {
    let mut all = vec![Backend::Interpreter];
    if cfg!(feature = "jit") {
        all.push(Backend::Jit);
    }
    all
}
const ADD: &str = "Public Function Add2(ByVal x As Double, ByVal y As Double) As Double\nAdd2 = x + y\nEnd Function\n";

#[test]
fn a_host_cancel_key_reaches_vba_without_changing_the_execution_budget() {
    use calcvba_hal::adapters::builder::HostBuilder;
    use calcvba_hal::callbacks::HostCallbacks;
    use calcvba_hal::model::{HostPolicy, native_host_profile};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    struct Interrupt {
        pending: AtomicBool,
        owner: std::thread::ThreadId,
    }

    impl HostCallbacks for Interrupt {
        fn on_msg_box(&self, _: &str, _: i32) -> i32 {
            1
        }

        fn on_input_box(&self, _: &str, default: &str) -> String {
            default.into()
        }

        fn on_status_bar(&self, _: &str) {}

        fn on_debug_print(&self, _: &str) {}

        fn take_user_interrupt(&self) -> bool {
            assert_eq!(std::thread::current().id(), self.owner);
            self.pending.swap(false, Ordering::AcqRel)
        }
    }

    let source = r#"
Public Function Probe() As Long
    On Error GoTo Interrupted
    DoEvents
    Probe = -1
    Exit Function
Interrupted:
    Probe = Err.Number
End Function
"#;
    let interrupt = Arc::new(Interrupt {
        pending: AtomicBool::new(false),
        owner: std::thread::current().id(),
    });
    let host = HostBuilder::new()
        .profile(native_host_profile())
        .policy(HostPolicy::native())
        .callbacks(interrupt.clone())
        .build();
    let module = Module::load("CancelKey", source).unwrap().with_host(host);
    for backend in backends() {
        let session = module.prepare(backend).unwrap();
        let entry = session
            .bind("CancelKey", "Probe", ProcedureKind::Function)
            .unwrap();
        interrupt.pending.store(true, Ordering::Release);
        assert!(matches!(
            session.call_bound(&entry, &[], 0),
            Err(Error::BudgetExceeded)
        ));
        assert!(interrupt.pending.load(Ordering::Acquire));
        assert_eq!(
            session.call_bound(&entry, &[], 1_000).unwrap(),
            Variant::from_i32(18),
            "{backend:?}",
        );
        assert_eq!(
            session.call_bound(&entry, &[], 1_000).unwrap(),
            Variant::from_i32(-1),
            "{backend:?}",
        );
    }
}

#[test]
fn module_variant_keeps_its_observation_between_calls() {
    let source = r#"
Private held As Variant
Public Sub Remember(ByVal incoming As Variant)
    held = incoming
End Sub
Public Function ReadHeld() As Variant
    ReadHeld = held
End Function
"#;
    let module = Module::load("Memory", source).unwrap();
    let tag = std::num::NonZeroU32::new(23).unwrap();
    for backend in backends() {
        let session = module.prepare(backend).unwrap();
        let store = session
            .bind("Memory", "Remember", ProcedureKind::Sub)
            .unwrap();
        let read = session
            .bind("Memory", "ReadHeld", ProcedureKind::Function)
            .unwrap();
        for plain in [Variant::from_f64(20.5), Variant::from_string("cached text")] {
            let mut observed = plain.clone();
            assert!(observed.set_observation_tag(tag));
            session.call_bound(&store, &[observed], 1000).unwrap();
            let retained = session.call_bound(&read, &[], 1000).unwrap();
            assert_eq!(retained, plain, "{backend:?}");
            assert_eq!(retained.observation_tag(), Some(tag), "{backend:?}");

            session.call_bound(&store, &[plain], 1000).unwrap();
            let current = session.call_bound(&read, &[], 1000).unwrap();
            assert_eq!(current.observation_tag(), None, "{backend:?}");
        }
    }
}

/// Excel (vbe2, 16.0.20625): `Calendar = 1` in one project leaves another's 0, and a Reset puts
/// the project's own back to 0.
#[test]
fn the_calendar_property_is_the_projects_own_until_it_resets() {
    let source = r#"
Public Sub SetHijri()
    Calendar = 1
End Sub
Public Function Shown() As String
    Shown = Calendar & " " & Year(#7/19/2023#) & " " & CStr(Year(CDate(CStr(#7/19/2023#))))
End Function
"#;
    let (gregorian, hijri) = ("0 2023 2023", "1 1445 1445");
    let module = Module::load("Dates", source).unwrap();
    for backend in backends() {
        let first = module.prepare(backend).unwrap();
        let second = module.prepare(backend).unwrap();
        let shown = |session: &calcvba_host::Session<'_>| {
            let shown = session
                .bind("Dates", "Shown", ProcedureKind::Function)
                .unwrap();
            let value = session.call_bound(&shown, &[], 1000).unwrap();
            value.as_bstr().unwrap().to_string()
        };
        let set = first.bind("Dates", "SetHijri", ProcedureKind::Sub).unwrap();
        first.call_bound(&set, &[], 1000).unwrap();
        assert_eq!(shown(&first), hijri, "{backend:?}");
        assert_eq!(shown(&second), gregorian, "{backend:?}");
        assert_eq!(shown(&first), hijri, "{backend:?}");
        assert_eq!(
            calcvba_runtime::calendar::current(),
            calcvba_runtime::calendar::Calendar::Gregorian
        );
        first.reset().unwrap();
        assert_eq!(shown(&first), gregorian, "{backend:?}");
    }
}

#[test]
fn typed_module_values_keep_observations_through_value_copies() {
    let tag = std::num::NonZeroU32::new(53).unwrap();
    for (declaration, plain) in [
        ("Double", Variant::from_f64(20.5)),
        ("String", Variant::from_string("cached text")),
    ] {
        let derived = if declaration == "Double" {
            "Public Function ReadDerived() As Variant\nReadDerived = held + 1\nEnd Function\n"
        } else {
            ""
        };
        let source = format!(
            r#"
Private held As {declaration}
Public Sub Remember(ByVal incoming As Variant)
    Dim copy As {declaration}
    copy = incoming
    held = copy
End Sub
Public Function ReadHeld() As Variant
    ReadHeld = held
End Function
{derived}
"#
        );
        let module = Module::load("Memory", &source).unwrap();
        for backend in backends() {
            let session = module.prepare(backend).unwrap();
            let store = session
                .bind("Memory", "Remember", ProcedureKind::Sub)
                .unwrap();
            let read = session
                .bind("Memory", "ReadHeld", ProcedureKind::Function)
                .unwrap();
            let mut observed = plain.clone();
            assert!(observed.set_observation_tag(tag));
            session.call_bound(&store, &[observed], 1000).unwrap();
            let retained = session.call_bound(&read, &[], 1000).unwrap();
            assert_eq!(retained, plain, "{backend:?} {declaration}");
            assert_eq!(
                retained.observation_tag(),
                Some(tag),
                "{backend:?} {declaration}"
            );
            if !derived.is_empty() {
                let add = session
                    .bind("Memory", "ReadDerived", ProcedureKind::Function)
                    .unwrap();
                let value = session.call_bound(&add, &[], 1000).unwrap();
                assert_eq!(value, Variant::from_f64(21.5), "{backend:?}");
                assert_eq!(value.observation_tag(), None, "{backend:?}");
            }
            session
                .call_bound(&store, std::slice::from_ref(&plain), 1000)
                .unwrap();
            let replaced = session.call_bound(&read, &[], 1000).unwrap();
            assert_eq!(
                replaced.observation_tag(),
                None,
                "{backend:?} {declaration}"
            );
        }
    }
}

/// From the second call on compiled code passes such a member its numbers in registers.
#[test]
fn a_class_member_keeps_the_observation_of_a_number_it_stores() {
    use calcvba_symbol::manifest as sym;
    let module = |name: &str, kind: sym::ModuleKind, source: &str| sym::ModuleUnit {
        module_name: name.into(),
        module_kind: kind,
        attributes: sym::ModuleAttributes::named(name),
        source: source.into(),
    };
    let probe = |name: &str, act: &str| {
        format!(
            "Public Function {name}(ByVal incoming As Variant) As Variant\n\
             Dim a As New Holder, given As Double, i As Long\ngiven = incoming\n\
             For i = 1 To 4\n{act}\nNext i\n{name} = a.Shown\nEnd Function\n"
        )
    };
    let main = [
        probe("Stored", "a.Take given"),
        probe("Moved", "a.Shown = given\na.Move"),
        probe("Computed", "a.Take given + 0"),
        probe("Replaced", "a.Take given\na.Take 20.5"),
    ]
    .concat();
    let holder = "Public Shown As Double\nPrivate other As Double\n\
         Public Sub Take(x As Double)\nShown = x\nEnd Sub\n\
         Public Sub Move()\nother = Shown\nShown = 0\nShown = other\nEnd Sub\n";
    let manifest = sym::SymbolProjectManifest {
        project_name: "Fields".into(),
        project_kind: sym::ProjectKind::Source,
        modules: vec![
            module("Main", sym::ModuleKind::Procedural, &main),
            module("Holder", sym::ModuleKind::Class, holder),
        ],
        references: Vec::new(),
        reference_projects: Vec::new(),
        conditional_constants: Default::default(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    };
    let tag = std::num::NonZeroU32::new(71).unwrap();
    let plain = Variant::from_f64(20.5);
    let mut observed = plain.clone();
    assert!(observed.set_observation_tag(tag));
    let module = Module::load_project(&manifest, &calcvba_symbol::CatalogTypeLibResolver).unwrap();
    for backend in backends() {
        let session = module.prepare(backend).unwrap();
        for (name, kept) in [
            ("Stored", Some(tag)),
            ("Moved", Some(tag)),
            ("Computed", None),
            ("Replaced", None),
        ] {
            let probe = session.bind("Main", name, ProcedureKind::Function).unwrap();
            for (given, expected) in [(&observed, kept), (&plain, None), (&observed, kept)] {
                let result = session
                    .call_bound(&probe, std::slice::from_ref(given), 10_000)
                    .unwrap();
                assert_eq!(result, plain, "{backend:?} {name}");
                assert_eq!(result.observation_tag(), expected, "{backend:?} {name}");
            }
        }
    }
}

#[test]
#[cfg(not(windows))]
fn portable_dictionary_binary_string_lookup_fits_execution_budget() {
    let source = r#"
Public Function Probe() As Long
    Dim d As New Scripting.Dictionary, i As Long
    For i = 1 To 512
        d("k" & i) = i
    Next i
    For i = 512 To 1 Step -1
        If d.Exists("k" & i) Then Probe = Probe + d("k" & i)
    Next i
    Probe = Probe + d.Count
End Function
"#;
    let module = Module::load("Api", source).unwrap();
    for backend in backends() {
        let session = module.prepare(backend).unwrap();
        let probe = session
            .bind("Api", "Probe", ProcedureKind::Function)
            .unwrap();
        let result = session
            .call_bound(&probe, &[], 600_000)
            .unwrap_or_else(|err| panic!("{backend:?}: {err}"));
        assert_eq!(result.as_i32(), Some(131_840), "{backend:?}");
    }
}

#[test]
fn bare_err_assignment_writes_number() {
    // The VBA Err object exposes Number as its default property.
    let source = r#"
Option Explicit
Public Function Probe() As String
    Err.Description = "carried"
    Let Err = "37"
    Probe = CStr(Err.Number) & "/" & Err.Description
End Function
"#;
    let module = Module::load("ErrDefault", source).unwrap();
    for backend in backends() {
        let session = module.prepare(backend).unwrap();
        let probe = session
            .bind("ErrDefault", "Probe", ProcedureKind::Function)
            .unwrap();
        let result = session.call_bound(&probe, &[], 1000).unwrap();
        assert_eq!(
            result.as_bstr().unwrap().as_str(),
            "37/carried",
            "{backend:?}"
        );
    }
}

#[test]
fn dynamic_raise_preserves_runtime_number_and_explicit_text_and_help_fields() {
    let source = r#"
Public Function DescribeFault(ByVal code As Long) As String
    On Error GoTo Handler
    Err.Raise code, "host-source", "host-description", "host-help", 73
    Exit Function
Handler:
    DescribeFault = CStr(Err.Number) & "|" & Err.Source & "|" & Err.Description & "|" & Err.HelpFile & "|" & CStr(Err.HelpContext)
End Function
Public Function UnhandledFault(ByVal code As Long) As Long
    Err.Raise code, "callee", "explicit message"
End Function
"#;
    for backend in backends() {
        let module = Module::load("Api", source).unwrap();
        let session = module.prepare(backend).unwrap();
        let handled = session
            .bind("Api", "DescribeFault", ProcedureKind::Function)
            .unwrap();
        let result = session
            .call_bound(&handled, &[Variant::from_i32(9)], 1000)
            .unwrap();
        assert_eq!(
            result.as_bstr().unwrap().as_str(),
            "9|host-source|host-description|host-help|73"
        );
        let unhandled = session
            .bind("Api", "UnhandledFault", ProcedureKind::Function)
            .unwrap();
        assert!(
            matches!(session.call_bound(&unhandled, &[Variant::from_i32(11)], 1000), Err(Error::Runtime { number: 11, description, vba_source }) if description == "explicit message" && vba_source == "callee")
        );
    }
}

#[test]
fn typed_and_dynamic_numeric_calls_match() {
    for backend in backends() {
        let module = Module::load("Math", ADD).unwrap();
        let session = module.prepare(backend).unwrap();
        let typed = session
            .bind_typed::<(f64, f64), f64>("Math", "Add2")
            .unwrap();
        let dynamic = session
            .bind("Math", "Add2", ProcedureKind::Function)
            .unwrap();
        for (a, b) in [(19.0, 23.0), (-1.0, 3.0), (-0.0, -0.0), (1e-200, 1e-200)] {
            let expected = session
                .call_bound(
                    &dynamic,
                    &[Variant::from_f64(a), Variant::from_f64(b)],
                    1000,
                )
                .unwrap()
                .as_f64()
                .unwrap();
            assert_eq!(
                session.call_typed(&typed, (a, b), 1000).unwrap().to_bits(),
                expected.to_bits()
            );
        }
        assert!(matches!(
            session.call_typed(&typed, (1.0, 2.0), 0),
            Err(Error::BudgetExceeded)
        ));
        assert!(matches!(
            session.call_typed(&typed, (f64::MAX, f64::MAX), 1000),
            Err(Error::Runtime { number: 6, .. })
        ));
        assert_eq!(
            session.call_typed(&typed, (19.0, 23.0), 1000).unwrap(),
            42.0
        );
    }
}

#[test]
fn stale_cross_session_and_failed_reload_handles_are_safe() {
    for backend in backends() {
        let mut session = Module::load("Math", ADD)
            .unwrap()
            .into_session(backend)
            .unwrap();
        let handle = session
            .bind_typed::<(f64, f64), f64>("Math", "Add2")
            .unwrap();
        let dynamic = session
            .bind("Math", "Add2", ProcedureKind::Function)
            .unwrap();
        let other = Module::load("Math", ADD)
            .unwrap()
            .into_session(backend)
            .unwrap();
        assert!(matches!(
            other.call_typed(&handle, (1.0, 2.0), 100),
            Err(Error::StaleHandle)
        ));
        // The old code is freed by successful reload; using either old handle
        // must fail before reading or calling its address.
        session
            .reload(Module::load("Math", &ADD.replace("x + y", "x * y")).unwrap())
            .unwrap();
        assert!(matches!(
            session.call_typed(&handle, (1.0, 2.0), 100),
            Err(Error::StaleHandle)
        ));
        assert!(matches!(
            session.call_bound(&dynamic, &[], 100),
            Err(Error::StaleHandle)
        ));
        let fresh = session
            .bind_typed::<(f64, f64), f64>("Math", "Add2")
            .unwrap();
        assert_eq!(session.call_typed(&fresh, (6.0, 7.0), 100).unwrap(), 42.0);
    }
}

#[test]
fn catalogue_retains_option_private_defaults_subs_and_accessors() {
    let source = "Option Private Module\nPublic Function Answer(Optional ByVal x As Long = 42) As Long\nAnswer = x\nEnd Function\nPrivate Function Hidden() As Long\nHidden = 7\nEnd Function\nPublic Sub Touch()\nEnd Sub\nPublic Property Get Size() As Long\nSize = 9\nEnd Property\nPublic Property Let Size(ByVal value As Long)\nEnd Property\n";
    let module = Module::load("Api", source).unwrap();
    let catalogue = module.procedures().collect::<Vec<_>>();
    assert_eq!(catalogue.len(), 5);
    assert!(catalogue.iter().all(|p| p.option_private_module));
    assert_eq!(
        catalogue[0].parameters[0].default,
        Some(calcvba_bundle::coreir::CoreConst::I32(42))
    );
    for backend in backends() {
        let session = module.prepare(backend).unwrap();
        assert!(matches!(
            session.bind("Api", "Hidden", ProcedureKind::Function),
            Err(Error::UnknownProcedure(_))
        ));
        let sub = session.bind("Api", "Touch", ProcedureKind::Sub).unwrap();
        assert_eq!(
            session.call_bound(&sub, &[], 1000).unwrap().vtype(),
            calcvba_runtime::VarType::Empty
        );
        let getter = session
            .bind("Api", "Size", ProcedureKind::PropertyGet)
            .unwrap();
        let typed_getter = session.bind_typed_handle::<(), i32>(&getter).unwrap();
        assert_eq!(session.call_typed(&typed_getter, (), 1000).unwrap(), 9);
        assert_eq!(
            session.call_bound(&getter, &[], 1000).unwrap().as_i32(),
            Some(9)
        );
        let setter = session
            .bind("Api", "Size", ProcedureKind::PropertyLet)
            .unwrap();
        session
            .call_bound(&setter, &[Variant::from_i32(20)], 1000)
            .unwrap();
    }
}

#[test]
fn long_overflow_and_division_faults_match() {
    let module = Module::load("Math", "Public Function Sum(ByVal a As Long, ByVal b As Long) As Long\nSum = a + b\nEnd Function\nPublic Function Divide(ByVal a As Double, ByVal b As Double) As Double\nDivide = a / b\nEnd Function\n").unwrap();
    for backend in backends() {
        let session = module.prepare(backend).unwrap();
        let sum = session
            .bind_typed::<(i32, i32), i32>("Math", "Sum")
            .unwrap();
        assert_eq!(session.call_typed(&sum, (19, 23), 1000).unwrap(), 42);
        assert!(matches!(
            session.call_typed(&sum, (i32::MAX, 1), 1000),
            Err(Error::Runtime { number: 6, .. })
        ));
        let divide = session
            .bind_typed::<(f64, f64), f64>("Math", "Divide")
            .unwrap();
        assert!(matches!(
            session.call_typed(&divide, (1.0, 0.0), 1000),
            Err(Error::Runtime { number: 11, .. })
        ));
    }
}

/// dc-tey4.12: a typed expression keeps 64 bits until it is stored, here as elsewhere.
#[test]
fn typed_expressions_keep_64_bits_until_they_are_stored() {
    let module = Module::load(
        "Math",
        "Public Function Rest(ByVal a As Double, ByVal b As Double) As Double\n\
         Dim s As Double\n    s = a * b\n    Rest = a * b - s\nEnd Function\n\
         Public Function Whole(ByVal n As Long, ByVal b As Double) As Long\n\
         Whole = n * b + 0.25\nEnd Function\n\
         Public Function Quotient(ByVal a As Double, ByVal b As Double) As Double\n\
         Quotient = a / b\nEnd Function\n",
    )
    .unwrap();
    for backend in backends() {
        let session = module.prepare(backend).unwrap();
        let bind = |name| session.bind_typed::<(f64, f64), f64>("Math", name).unwrap();
        // Excel's base.mul (extended-precision/excel.tsv).
        let (a, b) = (0x3FFD_2231_571A_0B95, 0x3FF9_B05B_FD7C_52AB);
        let rest = session
            .call_typed(&bind("Rest"), (f64::from_bits(a), f64::from_bits(b)), 1000)
            .unwrap();
        assert_eq!(rest.to_bits(), 0x3CA4_4000_0000_0000, "{backend:?}");
        let whole = session
            .bind_typed::<(i32, f64), i32>("Math", "Whole")
            .unwrap();
        assert_eq!(session.call_typed(&whole, (-7, 1.5), 1000).unwrap(), -10);
        assert!(matches!(
            session.call_typed(&whole, (i32::MAX, 2.0), 1000),
            Err(Error::Runtime { number: 6, .. })
        ));
        for (a, b, error) in [(1.0, 0.0, 11), (0.0, 0.0, 6), (1e300, 1e-300, 6)] {
            assert!(matches!(
                session.call_typed(&bind("Quotient"), (a, b), 1000),
                Err(Error::Runtime { number, .. }) if number == error
            ));
        }
    }
}

#[test]
fn typed_binding_refuses_byref_variant_and_wrong_signature() {
    let module = Module::load(
        "Math",
        &(ADD.to_owned() + "Public Function Dynamic(x)\nDynamic = x\nEnd Function\n"),
    )
    .unwrap();
    for backend in backends() {
        let session = module.prepare(backend).unwrap();
        assert!(matches!(
            session.bind_typed::<(i32, i32), f64>("Math", "Add2"),
            Err(Error::ArgumentMismatch)
        ));
        assert!(matches!(
            session.bind_typed::<(f64,), f64>("Math", "Dynamic"),
            Err(Error::UnsupportedSignature(_))
        ));
    }
}

#[test]
fn typed_native_argument_positions_control_flow_and_err_are_preserved() {
    let source = "Public Function Zero() As Long\nZero = 42\nEnd Function\nPublic Function Square(ByVal x As Double) As Double\nSquare = x * x\nEnd Function\nPublic Function Three(ByVal x As Double, ByVal y As Double, ByVal z As Double) As Double\nThree = x + y + z\nEnd Function\nPublic Function Mixed(ByVal a As Long, ByVal b As Double, ByVal c As Double, ByVal d As Long) As Double\nMixed = b + c\nEnd Function\nPublic Function MixedLong(ByVal a As Long, ByVal b As Double, ByVal c As Double, ByVal d As Long) As Long\nMixedLong = a + d\nEnd Function\nPublic Function Greatest(ByVal a As Double, ByVal b As Double) As Double\nIf a > b Then\nGreatest = a\nElse\nGreatest = b\nEnd If\nEnd Function\nPublic Function LastError() As Long\nLastError = Err.Number\nEnd Function\n";
    for backend in backends() {
        let session = Module::load("Abi", source)
            .unwrap()
            .into_session(backend)
            .unwrap();
        assert_eq!(
            session
                .call_typed(
                    &session.bind_typed::<(), i32>("Abi", "Zero").unwrap(),
                    (),
                    100
                )
                .unwrap(),
            42
        );
        assert_eq!(
            session
                .call_typed(
                    &session.bind_typed::<(f64,), f64>("Abi", "Square").unwrap(),
                    (3.0,),
                    100
                )
                .unwrap(),
            9.0
        );
        assert_eq!(
            session
                .call_typed(
                    &session
                        .bind_typed::<(f64, f64, f64), f64>("Abi", "Three")
                        .unwrap(),
                    (1.0, 2.0, 3.0),
                    100
                )
                .unwrap(),
            6.0
        );
        let mixed = session
            .bind_typed::<(i32, f64, f64, i32), f64>("Abi", "Mixed")
            .unwrap();
        assert_eq!(
            session
                .call_typed(&mixed, (1000, 19.0, 23.0, -9), 100)
                .unwrap(),
            42.0
        );
        let long = session
            .bind_typed::<(i32, f64, f64, i32), i32>("Abi", "MixedLong")
            .unwrap();
        assert_eq!(
            session
                .call_typed(&long, (19, 1000.0, -500.0, 23), 100)
                .unwrap(),
            42
        );
        let greatest = session
            .bind_typed::<(f64, f64), f64>("Abi", "Greatest")
            .unwrap();
        assert_eq!(session.call_typed(&greatest, (1.0, 2.0), 100).unwrap(), 2.0);
        assert_eq!(session.call_typed(&greatest, (3.0, 2.0), 100).unwrap(), 3.0);
        for invalid in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(matches!(
                session.call_typed(&greatest, (invalid, 2.0), 100),
                Err(Error::Runtime { number: 6, .. })
            ));
        }
        assert!(matches!(
            session.call_typed(&long, (i32::MAX, 0.0, 0.0, 1), 100),
            Err(Error::Runtime { number: 6, .. })
        ));
        let err = session
            .bind("Abi", "LastError", ProcedureKind::Function)
            .unwrap();
        assert_eq!(
            session.call_bound(&err, &[], 100).unwrap().as_i32(),
            Some(6)
        );
        assert!(matches!(
            session.call_typed(&long, (1, 0.0, 0.0, 1), 0),
            Err(Error::BudgetExceeded)
        ));
        assert_eq!(
            session.call_bound(&err, &[], 100).unwrap().as_i32(),
            Some(6)
        );
        session.reset().unwrap();
        assert_eq!(
            session.call_bound(&err, &[], 100).unwrap().as_i32(),
            Some(0)
        );
        assert_eq!(
            session.call_typed(&long, (19, 0.0, 0.0, 23), 100).unwrap(),
            42
        );
    }
}

#[test]
fn cached_sessions_have_distinct_handles_and_keep_code_live_after_eviction() {
    for backend in backends() {
        let mut cache = calcvba_host::CodeCache::new(1, 1024 * 1024);
        let first = cache
            .prepare(Module::load("Math", ADD).unwrap(), backend)
            .unwrap();
        let second = cache
            .prepare(Module::load("Math", ADD).unwrap(), backend)
            .unwrap();
        assert_eq!(first.code_identity(), second.code_identity());
        let handle = first.bind_typed::<(f64, f64), f64>("Math", "Add2").unwrap();
        assert!(matches!(
            second.call_typed(&handle, (19.0, 23.0), 100),
            Err(Error::StaleHandle)
        ));
        cache.clear();
        assert_eq!(first.call_typed(&handle, (19.0, 23.0), 100).unwrap(), 42.0);
        drop(first);
        assert!(matches!(
            second.call_typed(&handle, (19.0, 23.0), 100),
            Err(Error::StaleHandle)
        ));
    }
}

#[cfg(feature = "jit")]
#[test]
fn failed_jit_reload_preserves_the_old_generation() {
    let mut session = Module::load("Math", ADD)
        .unwrap()
        .into_session(Backend::Jit)
        .unwrap();
    let handle = session
        .bind_typed::<(f64, f64), f64>("Math", "Add2")
        .unwrap();
    // The test-only `test-decline` JIT feature declines procedures named *JitDeclineMarker*.
    let unsupported = Module::load(
        "Bad",
        "Public Function JitDeclineMarker()\nJitDeclineMarker = 1\nEnd Function\n",
    )
    .unwrap();
    let declines = unsupported.jit_declines().unwrap();
    assert_eq!(declines.len(), 1, "{declines:?}");
    assert!(declines[0].reason.contains("JitDeclineMarker"));
    assert_eq!(
        Module::load("Math", ADD).unwrap().jit_declines().unwrap(),
        []
    );
    assert!(matches!(
        session.reload(unsupported),
        Err(Error::UnsupportedBackend(_))
    ));
    assert_eq!(
        session.call_typed(&handle, (19.0, 23.0), 100).unwrap(),
        42.0
    );
}

#[test]
fn exact_carriers_preserve_null_cverr_and_unpaired_utf16() {
    let source = "Public Function Echo(ByVal value As Variant) As Variant\nEcho = value\nEnd Function\nPublic Function Fail()\nErr.Raise 13\nEnd Function\n";
    for backend in backends() {
        let session = Module::load("Values", source)
            .unwrap()
            .into_session(backend)
            .unwrap();
        let echo = session
            .bind("Values", "Echo", ProcedureKind::Function)
            .unwrap();
        for value in [
            Variant::null(),
            Variant::from_error_code(2042),
            Variant::from_i16(7),
            Variant::from_currency_scaled_i64(42_000),
            Variant::from_utf16_units(&[0xD800, 0, 0x03B1]),
        ] {
            let result = session
                .call_bound(&echo, std::slice::from_ref(&value), 100)
                .unwrap();
            assert_eq!(result.vtype(), value.vtype());
            if let Some(text) = value.as_bstr() {
                assert_eq!(
                    result.as_bstr().unwrap().to_utf16_units(),
                    text.to_utf16_units()
                );
            }
            if let Some(error) = value.as_error_code() {
                assert_eq!(result.as_error_code(), Some(error));
            }
        }
        let fail = session
            .bind("Values", "Fail", ProcedureKind::Function)
            .unwrap();
        assert!(matches!(
            session.call_bound(&fail, &[], 100),
            Err(Error::Runtime { number: 13, .. })
        ));
    }
}

#[test]
fn owning_integer_local_defaults_to_zero_and_checks_overflow() {
    let source = "
Public Function ReadCounter(ByVal seed As Long) As Variant
    If False Then
        Dim count As Integer
    End If
    If seed <> 0 Then count = seed
    ReadCounter = count
End Function
";
    for backend in backends() {
        let session = Module::load("Counter", source)
            .unwrap()
            .into_session(backend)
            .unwrap();
        let entry = session
            .bind("Counter", "ReadCounter", ProcedureKind::Function)
            .unwrap();
        let call = |seed| {
            session.call_values(
                &entry,
                &[calcvba_host_api::ValueSlot::Long(seed)],
                &mut calcvba_host_api::TypedContext {
                    remaining_blocks: 1_000,
                },
            )
        };
        for (seed, expected) in [(0, 0), (17, 17), (32767, 32767)] {
            assert!(matches!(
                call(seed).unwrap(),
                calcvba_host_api::Value::Variant(value) if value == Variant::from_i16(expected)
            ));
        }
        assert!(matches!(call(32768), Err(Error::Runtime { number: 6, .. })));
    }
}

#[test]
fn owning_withevents_assignment_retains_declared_interface() {
    let mut project = calcvba_host_api::Project::module(
        "Entry",
        "
Public Function ClearWatch() As Long
    Dim watcher As SheetWatcher
    Set watcher = New SheetWatcher
    watcher.ClearSource
    ClearWatch = 17
End Function
",
    );
    project.modules.push(calcvba_host_api::SourceModule {
        name: "SheetWatcher".into(),
        source: "
Private WithEvents source As Excel.Worksheet
Public Sub ClearSource()
    Set source = Nothing
End Sub
"
        .into(),
    });
    project
        .references
        .push(calcvba_host_api::TypeLibraryReference {
            name: "Excel".into(),
            libid: Some("00020813-0000-0000-C000-000000000046".into()),
            major: Some(1),
            minor: Some(9),
            lcid: Some(0),
            import_library: None,
        });
    let module = calcvba_host::provider::Provider::default()
        .with_class_modules(vec!["SheetWatcher".into()])
        .compile(&project)
        .unwrap();
    for backend in backends() {
        let session = module.clone().into_session(backend).unwrap();
        let entry = session
            .bind("Entry", "ClearWatch", ProcedureKind::Function)
            .unwrap();
        let value = session
            .call_values(
                &entry,
                &[],
                &mut calcvba_host_api::TypedContext {
                    remaining_blocks: 1_000,
                },
            )
            .unwrap();
        assert!(matches!(value, calcvba_host_api::Value::Long(17)));
    }
}

#[test]
fn owning_like_uses_module_compare_and_preserves_null() {
    let source = "
Option Compare Text
Public Function MatchesPattern(ByVal value As Variant) As Variant
    MatchesPattern = value Like \"alpha#\"
End Function
";
    for backend in backends() {
        let session = Module::load("Pattern", source)
            .unwrap()
            .into_session(backend)
            .unwrap();
        let entry = session
            .bind("Pattern", "MatchesPattern", ProcedureKind::Function)
            .unwrap();
        for (input, expected) in [
            (Variant::from_string("ALPHA7"), Variant::from_bool(true)),
            (Variant::from_string("ALPHA"), Variant::from_bool(false)),
            (Variant::null(), Variant::null()),
        ] {
            let result = session
                .call_values(
                    &entry,
                    &[calcvba_host_api::ValueSlot::Variant(&input)],
                    &mut calcvba_host_api::TypedContext {
                        remaining_blocks: 1_000,
                    },
                )
                .unwrap();
            assert!(matches!(result, calcvba_host_api::Value::Variant(value) if value == expected));
        }
    }
}

#[test]
fn owning_like_uses_project_objects_default_value() {
    let mut project = calcvba_host_api::Project::module(
        "Pattern",
        "
Public Function MatchAnswer() As Variant
    Dim value As Variant
    Set value = New Answer
    MatchAnswer = value Like \"alpha#\"
End Function
",
    );
    project.modules.push(calcvba_host_api::SourceModule {
        name: "Answer".into(),
        source: "
Public Property Get Number(Optional ByVal n As Long = 19) As Variant
    Number = n
End Property
Attribute Number.VB_UserMemId = 0
"
        .into(),
    });
    let module = calcvba_host::provider::Provider::default()
        .with_class_modules(vec!["Answer".into()])
        .compile(&project)
        .unwrap();
    for backend in backends() {
        let session = module.clone().into_session(backend).unwrap();
        let entry = session
            .bind("Pattern", "MatchAnswer", ProcedureKind::Function)
            .unwrap();
        let result = session
            .call_values(
                &entry,
                &[],
                &mut calcvba_host_api::TypedContext {
                    remaining_blocks: 1_000,
                },
            )
            .unwrap();
        assert!(
            matches!(result, calcvba_host_api::Value::Variant(value) if value.as_i32() == Some(19))
        );
    }
}

#[test]
fn typed_loop_uses_unboxed_locals_and_consumes_its_block_budget() {
    let source = "Public Function SumTo(ByVal count As Long) As Long\nDim total As Long\nDo While count > 0\ntotal = total + count\ncount = count - 1\nLoop\nSumTo = total\nEnd Function\n";
    for backend in backends() {
        let session = Module::load("Looping", source)
            .unwrap()
            .into_session(backend)
            .unwrap();
        let typed = session
            .bind_typed::<(i32,), i32>("Looping", "SumTo")
            .unwrap();
        assert_eq!(session.call_typed(&typed, (6,), 1000).unwrap(), 21);
        assert!(matches!(
            session.call_typed(&typed, (1000,), 10),
            Err(Error::BudgetExceeded)
        ));
        assert_eq!(session.call_typed(&typed, (6,), 1000).unwrap(), 21);
        let floating = Module::load("Looping", &source.replace("As Long", "As Double"))
            .unwrap()
            .into_session(backend)
            .unwrap();
        let typed = floating
            .bind_typed::<(f64,), f64>("Looping", "SumTo")
            .unwrap();
        assert_eq!(floating.call_typed(&typed, (2.5,), 1000).unwrap(), 4.5);
        assert!(matches!(
            floating.call_typed(&typed, (1000.0,), 10),
            Err(Error::BudgetExceeded)
        ));
    }
}

#[test]
fn finite_typed_host_inputs_are_a_boundary_check_not_a_different_vm_body() {
    let source = "Public Function IgnoreInput(ByVal value As Double) As Long\nIgnoreInput = 42\nEnd Function\n";
    for backend in backends() {
        let session = Module::load("Api", source)
            .unwrap()
            .into_session(backend)
            .unwrap();
        let bound = session
            .bind("Api", "IgnoreInput", ProcedureKind::Function)
            .unwrap();
        let typed = session.bind_typed_handle::<(f64,), i32>(&bound).unwrap();
        for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(matches!(
                session.call_typed(&typed, (value,), 100),
                Err(Error::Runtime { number: 6, .. })
            ));
            // The explicit exact-Variant route preserves engine carriers. An
            // unused value must not give VM3 a different body from the JIT.
            assert_eq!(
                session
                    .call_bound(&bound, &[Variant::from_f64(value)], 100)
                    .unwrap()
                    .as_i32(),
                Some(42)
            );
        }
    }
}

#[test]
fn module_qualified_handles_keep_compiler_ids_and_distinct_signatures() {
    use calcvba_symbol::manifest as sym;
    let manifest = sym::SymbolProjectManifest {
        project_name: "TwoModules".into(),
        project_kind: sym::ProjectKind::Library,
        modules: [("First", "Private Function Hidden() As Long\nEnd Function\nPublic Function Same(ByVal x As Long) As Long\nSame = x + 1\nEnd Function\n"), ("Second", "Public Function Same(ByVal x As Double) As Double\nSame = x + 2\nEnd Function\nPublic Sub Touch()\nEnd Sub\n")].into_iter().map(|(name, source)| sym::ModuleUnit {
            module_name: name.into(), module_kind: sym::ModuleKind::Procedural,
            attributes: sym::ModuleAttributes::named(name), source: source.into(),
        }).collect(),
        references: vec![], reference_projects: vec![],
        conditional_constants: Default::default(), conditional_compilation_target: Default::default(),
 codepage: None,
    };
    let module = Module::load_project(&manifest, &calcvba_symbol::CatalogTypeLibResolver).unwrap();
    for backend in backends() {
        let session = module.clone().into_session(backend).unwrap();
        let first = session.bind_typed::<(i32,), i32>("FIRST", "same").unwrap();
        let second = session.bind_typed::<(f64,), f64>("Second", "Same").unwrap();
        assert_eq!(session.call_typed(&first, (41,), 100).unwrap(), 42);
        assert_eq!(session.call_typed(&second, (41.0,), 100).unwrap(), 43.0);
        assert_eq!(session.procedures().len(), 4);
        assert!(session.com_interfaces().is_empty());
    }
}

#[test]
fn code_cache_key_includes_the_module_codepage() {
    use calcvba_symbol::manifest as sym;
    let source = "Public Function Probe() As Long\nProbe = Asc(ChrW(&H3042))\nEnd Function\n";
    let load = |codepage: u16| {
        let manifest = sym::SymbolProjectManifest {
            project_name: "Cp".into(),
            project_kind: sym::ProjectKind::Library,
            modules: vec![sym::ModuleUnit {
                module_name: "M".into(),
                module_kind: sym::ModuleKind::Procedural,
                attributes: sym::ModuleAttributes::named("M"),
                source: source.into(),
            }],
            references: vec![],
            reference_projects: vec![],
            conditional_constants: Default::default(),
            conditional_compilation_target: Default::default(),
            codepage: Some(codepage),
        };
        Module::load_project(&manifest, &calcvba_symbol::CatalogTypeLibResolver).unwrap()
    };
    for backend in backends() {
        let mut cache = calcvba_host::CodeCache::new(4, 1024 * 1024);
        let mut answers = Vec::new();
        for codepage in [1252, 932] {
            let session = cache.prepare(load(codepage), backend).unwrap();
            let handle = session.bind("M", "Probe", ProcedureKind::Function).unwrap();
            answers.push(session.call_bound(&handle, &[], 100).unwrap().as_i32());
        }
        assert_eq!(answers, [Some(63), Some(-32096)], "{backend:?}");
    }
}

#[test]
fn host_policy_codepage_overrides_the_module_codepage() {
    let source = "Public Function Probe() As Long\nProbe = Asc(ChrW(&H3042))\nEnd Function\n";
    let host = calcvba_hal::adapters::builder::HostBuilder::new()
        .policy(calcvba_hal::HostPolicy::default().with_codepage(932))
        .build();
    for backend in backends() {
        let session = Module::load("M", source)
            .unwrap()
            .with_host(host.clone())
            .into_session(backend)
            .unwrap();
        let handle = session.bind("M", "Probe", ProcedureKind::Function).unwrap();
        assert_eq!(
            session.call_bound(&handle, &[], 100).unwrap().as_i32(),
            Some(-32096),
            "{backend:?}"
        );
    }
}

#[test]
fn explicit_project_codepage_applies_and_host_policy_still_overrides_it() {
    use calcvba_symbol::manifest as sym;
    let source = "Public Function Probe() As Long\nProbe = Asc(ChrW(&H3042))\nEnd Function\n";
    let load = |codepage: u16| {
        let manifest = sym::SymbolProjectManifest {
            project_name: "Cp".into(),
            project_kind: sym::ProjectKind::Library,
            modules: vec![sym::ModuleUnit {
                module_name: "M".into(),
                module_kind: sym::ModuleKind::Procedural,
                attributes: sym::ModuleAttributes::named("M"),
                source: source.into(),
            }],
            references: vec![],
            reference_projects: vec![],
            conditional_constants: Default::default(),
            conditional_compilation_target: Default::default(),
            codepage: Some(codepage),
        };
        Module::load_project(&manifest, &calcvba_symbol::CatalogTypeLibResolver).unwrap()
    };
    let policy_932 = calcvba_hal::adapters::builder::HostBuilder::new()
        .policy(calcvba_hal::HostPolicy::default().with_codepage(932))
        .build();
    let policy_1252 = calcvba_hal::adapters::builder::HostBuilder::new()
        .policy(calcvba_hal::HostPolicy::default().with_codepage(1252))
        .build();
    for backend in backends() {
        // (project codepage, host policy, expected Asc): the policy wins when it is set.
        for (project, host, expected) in [
            (1252, Some(policy_932.clone()), -32096),
            (932, Some(policy_1252.clone()), 63),
            (932, None, -32096),
        ] {
            let mut module = load(project);
            if let Some(host) = host {
                module = module.with_host(host);
            }
            let session = module.into_session(backend).unwrap();
            let handle = session.bind("M", "Probe", ProcedureKind::Function).unwrap();
            assert_eq!(
                session.call_bound(&handle, &[], 100).unwrap().as_i32(),
                Some(expected),
                "{backend:?} project {project}"
            );
        }
    }
}

/// `End` ends the whole run and resets the project (dc-gp951). Excel (ww23, 16.0.20625):
/// `End` raises 0x800A9C68 to the calling `Application.Run`, and a module variable set before
/// `End`, here or before an `End` in a called procedure, reads 0 afterwards. The End statement
/// page: `End` "resets all module-level variables and all static local variables in all
/// modules".
#[test]
fn end_ends_the_run_and_resets_module_and_static_state() {
    let source = r#"
Private v As Long
Public Function Bump() As Long
    v = v + 1
    Bump = v
End Function
Public Function ReadV() As Long
    ReadV = v
End Function
Public Function CountStatic() As Long
    Static n As Long
    n = n + 1
    CountStatic = n
End Function
Public Function SetAndEnd() As Long
    v = 5
    SetAndEnd = 1
    End
End Function
Public Function EndInCallee() As Long
    v = 7
    CountStatic
    Inner
    EndInCallee = 2
End Function
Private Sub Inner()
    End
End Sub
"#;
    let module = Module::load("Ender", source).unwrap();
    for backend in backends() {
        let session = module.prepare(backend).unwrap();
        let call = |name: &str| {
            let handle = session
                .bind("Ender", name, ProcedureKind::Function)
                .unwrap();
            session.call_bound(&handle, &[], 10_000)
        };
        let long = |name: &str| call(name).unwrap().as_i32();
        assert_eq!(long("Bump"), Some(1), "{backend:?}");
        assert_eq!(long("Bump"), Some(2), "{backend:?}");
        assert_eq!(long("CountStatic"), Some(1), "{backend:?}");
        assert!(
            matches!(call("SetAndEnd"), Err(Error::Ended)),
            "{backend:?}"
        );
        assert_eq!(long("ReadV"), Some(0), "{backend:?}");
        assert_eq!(long("CountStatic"), Some(1), "{backend:?}");
        assert_eq!(long("CountStatic"), Some(2), "{backend:?}");
        assert!(
            matches!(call("EndInCallee"), Err(Error::Ended)),
            "{backend:?}"
        );
        assert_eq!(long("ReadV"), Some(0), "{backend:?}");
        assert_eq!(long("CountStatic"), Some(1), "{backend:?}");
        assert_eq!(long("Bump"), Some(1), "{backend:?}");
        // The typed entries have no End: they refuse a project that has one, and the
        // Variant entry above runs it.
        assert!(
            matches!(
                session.bind_typed::<(), i32>("Ender", "Bump"),
                Err(Error::UnsupportedSignature(reason)) if reason.contains("End")
            ),
            "{backend:?}"
        );
    }
}

/// `End` closes the files `Open` opened (the End statement page: "files opened by using the
/// Open statement are closed"): after it, `FreeFile` gives the file number the ended run held.
#[test]
#[cfg_attr(target_family = "wasm", ignore = "needs a temporary folder")]
fn end_closes_the_files_open_opened() {
    let directory = std::env::temp_dir().join(format!("calcvba-end-files-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let path = directory.join("ended.txt");
    let source = format!(
        "Public Function OpenAndEnd() As Long\n    Open \"{}\" For Output As #1\n    Print #1, \"kept\"\n    End\nEnd Function\nPublic Function Free() As Long\n    Free = FreeFile\nEnd Function\n",
        path.display()
    );
    let host = calcvba_hal::adapters::builder::HostBuilder::new()
        .profile(calcvba_hal::model::native_host_profile())
        .policy(calcvba_hal::HostPolicy::native())
        .build();
    for backend in backends() {
        let session = Module::load("Files", &source)
            .unwrap()
            .with_host(host.clone())
            .into_session(backend)
            .unwrap();
        let call = |name: &str| {
            let handle = session
                .bind("Files", name, ProcedureKind::Function)
                .unwrap();
            session.call_bound(&handle, &[], 10_000)
        };
        assert_eq!(call("Free").unwrap().as_i32(), Some(1), "{backend:?}");
        assert!(
            matches!(call("OpenAndEnd"), Err(Error::Ended)),
            "{backend:?}"
        );
        assert_eq!(call("Free").unwrap().as_i32(), Some(1), "{backend:?}");
        // Closing flushed what the ended run printed.
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "kept\r\n",
            "{backend:?}"
        );
        std::fs::remove_file(&path).unwrap();
    }
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
fn guarded_read_only_open_preserves_native_storage() {
    use calcvba_hal::adapters::builder::HostBuilder;
    use calcvba_hal::model::native_host_profile;
    use calcvba_hal::{Capability, CapabilitySet, HostPolicy, PolicyHost};
    use std::{env, fs, process};

    const CHILD: &str = "CALCVBA_GUARDED_OPEN_SCRATCH";
    let Some(scratch) = env::var_os(CHILD) else {
        let scratch = env::temp_dir().join(format!("calcvba-guarded-open-{}", process::id()));
        fs::create_dir(&scratch).unwrap();
        let result = process::Command::new(env::current_exe().unwrap())
            .args([
                "--exact",
                "hosting::guarded_read_only_open_preserves_native_storage",
                "--nocapture",
            ])
            .env(CHILD, &scratch)
            .env("TMPDIR", &scratch)
            .env("TMP", &scratch)
            .env("TEMP", &scratch)
            .output();
        fs::remove_dir_all(&scratch).unwrap();
        let output = result.unwrap();
        assert!(
            output.status.success(),
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    };
    let scratch = std::path::PathBuf::from(scratch);
    assert_eq!(
        env::temp_dir().canonicalize().unwrap(),
        scratch.canonicalize().unwrap()
    );
    let existing = scratch.join("existing.txt");
    fs::write(&existing, b"original").unwrap();
    let module = Module::load(
        "Files",
        r#"
Public Function FileSize(ByVal Path As Variant) As Long
    Open Path For Binary Access Read As #1
    FileSize = LOF(1)
    Close #1
End Function
"#,
    )
    .unwrap();
    for backend in backends() {
        let host = HostBuilder::new()
            .profile(native_host_profile())
            .policy(HostPolicy::native())
            .build();
        let host = PolicyHost::with_denied(host, CapabilitySet::of(&[Capability::FsWrite]));
        let session = module
            .clone()
            .with_host(host.into_host())
            .into_session(backend)
            .unwrap();
        let entry = session
            .bind("Files", "FileSize", ProcedureKind::Function)
            .unwrap();
        let call = |path| session.call_bound(&entry, &[path], 10_000);
        assert_eq!(
            call(Variant::from_string(existing.to_str().unwrap())).unwrap(),
            Variant::from_i32(8),
            "{backend:?}"
        );
        let missing = call(Variant::from_i32(1));
        let entries = fs::read_dir(&scratch)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect::<Vec<_>>();
        assert_eq!(
            entries.as_slice(),
            std::slice::from_ref(&existing),
            "{backend:?}: {missing:?}"
        );
        assert_eq!(fs::read(&existing).unwrap(), b"original", "{backend:?}");
        assert!(missing.is_err(), "{backend:?}: {missing:?}");
    }
}

#[test]
#[cfg_attr(target_family = "wasm", ignore = "needs a temporary folder")]
fn guarded_end_refuses_to_flush_a_preopened_file() {
    use calcvba_hal::{Capability, Decision, HalProfileId, HostPolicy, PolicyHost};

    let path = std::env::temp_dir().join(format!("calcvba-guarded-end-{}.txt", std::process::id()));
    let profile = if cfg!(windows) {
        HalProfileId::Windows
    } else if cfg!(target_os = "macos") {
        HalProfileId::MacOs
    } else {
        HalProfileId::Linux
    };
    let module = Module::load("Files", "Public Sub StopNow()\n    End\nEnd Sub\n").unwrap();
    for backend in backends() {
        std::fs::write(&path, "original").unwrap();
        let host = calcvba_hal::adapters::builder::HostBuilder::new()
            .profile(profile)
            .policy(HostPolicy::native())
            .build();
        let file = host
            .fs()
            .open_variant(
                Variant::from_string(path.to_str().unwrap()),
                Variant::from_i32((1 << 16) | 2),
            )
            .unwrap();
        host.fs()
            .print_line_variant(file, Variant::from_string("pending"))
            .unwrap();
        let policy = PolicyHost::safe(host);
        let audit = policy.audit();
        let session = module
            .clone()
            .with_host(policy.into_host())
            .into_session(backend)
            .unwrap();
        let stop = session
            .bind("Files", "StopNow", ProcedureKind::Sub)
            .unwrap();
        let result = session.call_bound(&stop, &[], 10_000);
        let content = std::fs::read_to_string(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert!(
            matches!(&result, Err(Error::Runtime { number: 70, description, .. })
                if description == "Permission denied"),
            "{backend:?}: {result:?}"
        );
        assert_eq!(content, "original", "{backend:?}");
        let records = audit.drain().records;
        assert_eq!(records.len(), 1, "{backend:?}: {records:?}");
        assert_eq!(records[0].capability, Capability::FsWrite);
        assert_eq!(records[0].decision, Decision::Denied);
        assert_eq!(records[0].err_number, Some(70));
    }
}

#[derive(Default)]
struct Printed(std::sync::Mutex<Vec<String>>);

impl calcvba_hal::callbacks::HostCallbacks for Printed {
    fn on_msg_box(&self, _prompt: &str, style: i32) -> i32 {
        style.max(1)
    }
    fn on_input_box(&self, _prompt: &str, default: &str) -> String {
        default.to_string()
    }
    fn on_status_bar(&self, _text: &str) {}
    fn on_debug_print(&self, text: &str) {
        self.0.lock().unwrap().push(text.to_string());
    }
}

/// `End` destroys the objects module variables hold without their `Class_Terminate` (the End
/// statement page: "Code you have placed in the ... Terminate events of ... class modules is
/// not executed"), here an object an earlier call stored; the reset project runs on.
#[test]
fn end_destroys_held_objects_without_class_terminate() {
    use calcvba_symbol::manifest as sym;
    let module = |name: &str, kind: sym::ModuleKind, source: &str| sym::ModuleUnit {
        module_name: name.into(),
        module_kind: kind,
        attributes: sym::ModuleAttributes::named(name),
        source: source.into(),
    };
    let manifest = sym::SymbolProjectManifest {
        project_name: "Ender".into(),
        project_kind: sym::ProjectKind::Source,
        modules: vec![
            module(
                "Main",
                sym::ModuleKind::Procedural,
                "Private held As Tracer\nPublic Function Hold() As Long\nSet held = New Tracer\nHold = 1\nEnd Function\nPublic Function Ender() As Long\nEnd\nEnd Function\nPublic Function Drop() As Long\nSet held = Nothing\nDrop = 2\nEnd Function\n",
            ),
            module(
                "Tracer",
                sym::ModuleKind::Class,
                "Private Sub Class_Terminate()\nDebug.Print \"terminate\"\nEnd Sub\n",
            ),
        ],
        references: Vec::new(),
        reference_projects: Vec::new(),
        conditional_constants: Default::default(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    };
    for backend in backends() {
        let printed = std::sync::Arc::new(Printed::default());
        let host = calcvba_hal::adapters::builder::HostBuilder::new()
            .profile(calcvba_hal::model::HalProfileId::Linux)
            .callbacks(printed.clone())
            .build();
        let session = Module::load_project(&manifest, &calcvba_symbol::CatalogTypeLibResolver)
            .unwrap()
            .with_host(host)
            .into_session(backend)
            .unwrap();
        let call = |name: &str| {
            let handle = session.bind("Main", name, ProcedureKind::Function).unwrap();
            session.call_bound(&handle, &[], 10_000)
        };
        // Without End, releasing the object runs its Class_Terminate.
        assert_eq!(call("Hold").unwrap().as_i32(), Some(1), "{backend:?}");
        assert_eq!(call("Drop").unwrap().as_i32(), Some(2), "{backend:?}");
        assert_eq!(
            std::mem::take(&mut *printed.0.lock().unwrap()),
            ["terminate"],
            "{backend:?}"
        );
        assert_eq!(call("Hold").unwrap().as_i32(), Some(1), "{backend:?}");
        assert!(matches!(call("Ender"), Err(Error::Ended)), "{backend:?}");
        assert_eq!(call("Drop").unwrap().as_i32(), Some(2), "{backend:?}");
        assert_eq!(call("Hold").unwrap().as_i32(), Some(1), "{backend:?}");
        assert!(
            printed.0.lock().unwrap().is_empty(),
            "{backend:?}: {:?}",
            printed.0.lock().unwrap()
        );
    }
}

/// `End` in a document's event handler (dc-gp951). With no VBA running the handler is the run:
/// `End` ends it and resets the project, the source sees the event handled, and the document
/// stays attached, as after the host's reset. From a macro's write the handler runs nested on
/// the macro's run, and `End` ends the macro too: the code after the write does not run (End
/// statement page: End "stops code execution abruptly"; Excel probe events8end for a WithEvents
/// handler).
mod end_in_document_events {
    use super::*;
    use crate::service_early_binding::{NodeKind, TestHost, TwoLibResolver, World, make_object};
    use calcvba_host::provider::Provider;
    use calcvba_host_api as api;
    use std::rc::Rc;
    use std::sync::{Arc, Mutex};

    const API: &str = r#"
Public Counter As Long
Public Function ReadCounter() As Long
    ReadCounter = Counter
End Function
Public Function WriteAndCount(ByVal Target As AlphaLib.Item, ByVal v As Long) As Long
    Target.Value = v
    WriteAndCount = Counter
End Function
Public Function WriteTwice(ByVal Target As AlphaLib.Item) As Long
    Target.Value = 0
    Target.Value = 9
    WriteTwice = Counter
End Function
"#;
    const DOC: &str = r#"
Private Sub SheetDoc_Changed(ByVal Target As AlphaLib.Item)
    If Target.Value = 0 Then End
    Counter = Counter + 1
End Sub
"#;

    #[test]
    fn end_in_a_document_handler_ends_the_run_and_resets_the_project() {
        let mut project = api::Project::module("Api", API);
        project.modules.push(api::SourceModule {
            name: "Doc1".into(),
            source: DOC.into(),
        });
        project.references = vec![
            api::TypeLibraryReference::named("AlphaLib"),
            api::TypeLibraryReference::named("BetaLib"),
        ];
        for backend in backends() {
            let world = Rc::new(World::default());
            let host = Arc::new(TestHost {
                base: calcvba_hal::adapters::builder::HostBuilder::new().build(),
                root: Mutex::new(None),
            });
            let session = Provider::with_host(host)
                .with_type_libraries(Rc::new(TwoLibResolver))
                .with_document_modules(vec![("Doc1".into(), "AlphaLib.SheetDoc".into())])
                .compile(&project)
                .unwrap()
                .into_session(backend)
                .unwrap();
            let sheet = make_object(world.clone(), NodeKind::Sheet("Main".into()));
            session
                .attach_document("Doc1", &sheet)
                .unwrap_or_else(|e| panic!("{backend:?}: {e:?}"));
            let item = make_object(world.clone(), NodeKind::Item("A1".into()));
            let set = |v: i32| {
                world
                    .cells
                    .borrow_mut()
                    .insert("A1".into(), Variant::from_i32(v));
            };
            let fire = || {
                let callback = world.callbacks.borrow().last().cloned().unwrap();
                callback(&mut [api::Value::Object(Some(item.clone()))])
            };
            let call = |name: &str, args: &[Variant]| {
                let handle = session.bind("Api", name, ProcedureKind::Function).unwrap();
                session.call_bound(&handle, args, 10_000)
            };
            let counter = || call("ReadCounter", &[]).unwrap().as_i32();
            // The host's event while no VBA runs.
            set(5);
            assert_eq!(
                fire(),
                Ok(()),
                "{backend:?} {:?}",
                session.take_event_error()
            );
            assert_eq!(counter(), Some(1), "{backend:?}");
            set(0);
            assert_eq!(fire(), Ok(()), "{backend:?}");
            assert_eq!(counter(), Some(0), "{backend:?}");
            set(5);
            assert_eq!(fire(), Ok(()), "{backend:?}");
            assert_eq!(counter(), Some(1), "{backend:?}");
            // A macro's write raises the event; the handler runs on the macro's run.
            world.raise_on_write.set(true);
            let target = Variant::from_object_ref(item.object_ref());
            assert_eq!(
                call("WriteAndCount", &[target.clone(), Variant::from_i32(7)])
                    .unwrap()
                    .as_i32(),
                Some(2),
                "{backend:?}"
            );
            assert!(
                matches!(call("WriteTwice", &[target]), Err(Error::Ended)),
                "{backend:?}"
            );
            assert_eq!(world.cells.borrow()["A1"].as_i16(), Some(0), "{backend:?}");
            assert_eq!(counter(), Some(0), "{backend:?}");
        }
    }

    /// A project that passes array elements and fields ByRef: its document handlers run when no
    /// VBA does and on a macro's run, and a write made while the element is passed is kept.
    #[test]
    fn a_document_handler_and_a_macro_pass_elements_by_reference() {
        let mut project = api::Project::module(
            "Api",
            r#"
Public Type Entry
    Tally(1 To 3) As Long
End Type
Public Entries(1 To 2) As Entry
Public Sub Bump(ByRef tally As Long, ByVal by As Long)
    tally = tally + by
    Entries(2).Tally(3) = Entries(2).Tally(3) * 2
    tally = tally + 1
End Sub
Public Function ReadTally() As Long
    ReadTally = Entries(2).Tally(3)
End Function
Public Function WriteAndRead(ByVal Target As AlphaLib.Item, ByVal v As Long) As Long
    Target.Value = v
    Bump Entries(2).Tally(3), 1
    WriteAndRead = Entries(2).Tally(3)
End Function
Public Function Plain(ByVal x As Double) As Double
    Plain = x * 2
End Function
"#,
        );
        project.modules.push(api::SourceModule {
            name: "Doc1".into(),
            source: "Private Sub SheetDoc_Changed(ByVal Target As AlphaLib.Item)\n\
                     Bump Entries(2).Tally(3), Target.Value\nEnd Sub\n"
                .into(),
        });
        project.references = vec![
            api::TypeLibraryReference::named("AlphaLib"),
            api::TypeLibraryReference::named("BetaLib"),
        ];
        for backend in backends() {
            let world = Rc::new(World::default());
            let host = Arc::new(TestHost {
                base: calcvba_hal::adapters::builder::HostBuilder::new().build(),
                root: Mutex::new(None),
            });
            let session = Provider::with_host(host)
                .with_type_libraries(Rc::new(TwoLibResolver))
                .with_document_modules(vec![("Doc1".into(), "AlphaLib.SheetDoc".into())])
                .compile(&project)
                .unwrap()
                .into_session(backend)
                .unwrap();
            let sheet = make_object(world.clone(), NodeKind::Sheet("Main".into()));
            session.attach_document("Doc1", &sheet).unwrap();
            let item = make_object(world.clone(), NodeKind::Item("A1".into()));
            let call = |name: &str, args: &[Variant]| {
                let handle = session.bind("Api", name, ProcedureKind::Function).unwrap();
                session.call_bound(&handle, args, 10_000).unwrap()
            };
            world
                .cells
                .borrow_mut()
                .insert("A1".into(), Variant::from_i32(5));
            let callback = world.callbacks.borrow().last().cloned().unwrap();
            assert_eq!(
                callback(&mut [api::Value::Object(Some(item.clone()))]),
                Ok(()),
                "{backend:?} {:?}",
                session.take_event_error()
            );
            // (0 + 5) * 2 + 1
            assert_eq!(call("ReadTally", &[]).as_i32(), Some(11), "{backend:?}");
            world.raise_on_write.set(true);
            let target = Variant::from_object_ref(item.object_ref());
            // The handler: (11 + 7) * 2 + 1 = 37; then the macro: (37 + 1) * 2 + 1.
            assert_eq!(
                call("WriteAndRead", &[target, Variant::from_i32(7)]).as_i32(),
                Some(77),
                "{backend:?}"
            );
            assert_eq!(
                call("Plain", &[Variant::from_f64(1.5)]).as_f64(),
                Some(3.0),
                "{backend:?}"
            );
        }
    }
}

#[test]
fn let_to_an_object_getter_updates_the_returned_default_property() {
    use calcvba_host::provider::Provider;
    use calcvba_host_api::{Project, SourceModule};

    let mut project = Project::module(
        "Entry",
        r#"
Public Function ReadNotice() As String
    Dim panel As NoticePanel
    Set panel = New NoticePanel
    panel.Notice = "First"
    With panel
        .Notice = .Notice.Caption & " Ready"
        ReadNotice = .Notice.Caption
    End With
End Function
"#,
    );
    project.modules.extend([
        SourceModule {
            name: "NoticePanel".into(),
            source: r#"
Private stored As CaptionControl
Public Property Get Notice() As Object
    If stored Is Nothing Then Set stored = New CaptionControl
    Set Notice = stored
End Property
"#
            .into(),
        },
        SourceModule {
            name: "CaptionControl".into(),
            source: r#"
Private current As String
Public Property Get Caption() As String
    Caption = current
End Property
Attribute Caption.VB_UserMemId = 0
Public Property Let Caption(ByVal text As String)
    current = text
End Property
"#
            .into(),
        },
    ]);
    let module = Provider::default()
        .with_class_modules(vec!["NoticePanel".into(), "CaptionControl".into()])
        .compile(&project)
        .unwrap();
    for backend in backends() {
        let session = module.clone().into_session(backend).unwrap();
        let entry = session
            .bind("Entry", "ReadNotice", ProcedureKind::Function)
            .unwrap();
        let actual = session.call_bound(&entry, &[], 1_000).unwrap();
        assert_eq!(actual.as_bstr().unwrap().as_str(), "First Ready");
    }
}

#[test]
fn owning_iif_returns_the_selected_label_and_evaluates_both_parts() {
    use calcvba_host_api::{TypedContext, Value};

    let source = r#"
Public Sub Caption(ByVal selected As Boolean, ByVal denominator As Long, ByRef label As Variant)
    label = CStr(IIf(selected, "Active", 8 / denominator))
End Sub
"#;
    for backend in backends() {
        let session = Module::load("Labels", source)
            .unwrap()
            .into_session(backend)
            .unwrap();
        let caption = session
            .bind("Labels", "Caption", ProcedureKind::Sub)
            .unwrap();
        let mut context = TypedContext {
            remaining_blocks: 1_000,
        };
        for (selected, expected) in [(true, "Active"), (false, "4")] {
            let mut args = [
                Value::Boolean(selected),
                Value::Long(2),
                Value::Variant(Variant::empty()),
            ];
            session
                .call_values_with_writebacks(&caption, &mut args, &mut context)
                .unwrap();
            assert!(
                matches!(&args[2], Value::Variant(value) if value.as_bstr().is_some_and(|text| text.as_str() == expected))
            );
        }
        let mut args = [
            Value::Boolean(true),
            Value::Long(0),
            Value::Variant(Variant::from_string("unchanged")),
        ];
        assert!(matches!(
            session.call_values_with_writebacks(&caption, &mut args, &mut context),
            Err(Error::Runtime { number: 11, .. })
        ));
        assert!(
            matches!(&args[2], Value::Variant(value) if value.as_bstr().is_some_and(|text| text.as_str() == "unchanged"))
        );
    }
}

#[test]
fn portable_vbide_reference_binds_documented_types_and_properties() {
    use calcvba_host::provider::Provider;
    use calcvba_host_api::{Project, SourceModule, TypeLibraryReference};

    let mut project = Project::module(
        "Inspection",
        r#"
Option Explicit

Public Function IsProtected(ByVal target As VBIDE.VBProject) As Boolean
    IsProtected = target.Protection = vbext_pp_locked
End Function
Public Function ProjectsInView(ByVal ide As VBIDE.VBE) As Long
    ProjectsInView = ide.VBProjects.Count
End Function
Public Function FirstProjectName(ByVal ide As VBIDE.VBE) As String
    FirstProjectName = ide.VBProjects(1).Name
End Function
"#,
    );
    project.references.push(TypeLibraryReference {
        name: "VBIDE".into(),
        libid: Some("{0002E157-0000-0000-C000-000000000046}".into()),
        major: Some(5),
        minor: Some(3),
        lcid: Some(0),
        import_library: None,
    });
    project.modules.push(SourceModule {
        name: "MenuObserver".into(),
        source: r#"
Option Explicit
Private WithEvents clicks As VBIDE.CommandBarEvents
Public Sub Listen(ByVal editor As VBIDE.VBE, ByVal control As Object)
    Set clicks = editor.Events.CommandBarEvents(control)
End Sub
Private Sub clicks_Click(ByVal control As Object, ByRef handled As Boolean, ByRef cancelDefault As Boolean)
    handled = True
    cancelDefault = False
End Sub
"#.into(),
    });
    let module = Provider::default()
        .with_class_modules(vec!["MenuObserver".into()])
        .compile(&project)
        .unwrap();
    let project = module
        .com_interfaces()
        .iter()
        .find(|interface| interface.name().eq_ignore_ascii_case("VBIDE.VBProject"))
        .unwrap();
    assert!(
        project
            .com_members()
            .unwrap()
            .iter()
            .any(|member| member.name == "Protection" && member.token == 131)
    );
}
