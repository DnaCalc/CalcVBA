//! dc-8f3x: calls qualified with the VBA library name (`VBA.Join`, `VBA.CDate`) link in the
//! typed source-project route (the route DNA Calc's `load_project` uses).
use crate::typed_host as support;
use calcvba_host::provider::Provider;
use calcvba_host_api::{self as api, RuntimeProvider};

const SOURCE: &str = "Public Function JoinedLength() As Double
    JoinedLength = Len(VBA.Join(Array(\"ab\", \"cd\"), \"-\"))
End Function
Public Function QualifiedDate() As Double
    QualifiedDate = CDbl(VBA.CDate(\"2020-01-02\"))
End Function
Public Function PlainDate() As Double
    PlainDate = CDbl(CDate(\"2020-01-02\"))
End Function
";

fn call(session: &dyn api::Session, name: &str) -> f64 {
    let bound = session
        .bind_slots("Api", name, &[], api::ScalarType::Double)
        .unwrap_or_else(|e| panic!("{name}: {e:?}"));
    let frame = api::InvocationFrame::new(1, None, std::rc::Rc::new(0u64));
    let mut invocation = session
        .begin_invocation(&bound, &[], frame, 10_000)
        .unwrap();
    for _ in 0..100_000 {
        match invocation.resume(1).unwrap() {
            api::InvocationProgress::Suspended => {}
            api::InvocationProgress::Returned(api::OwnedValue::Double(v)) => return v,
            api::InvocationProgress::Returned(other) => panic!("{name}: {other:?}"),
        }
    }
    panic!("{name}: did not return")
}

#[test]
fn library_qualified_join_and_cdate_link() {
    for backend in support::backends() {
        let session = Provider::default()
            .load(
                &api::Project::module("Api", SOURCE),
                backend,
                api::HOST_API_ABI,
            )
            .expect("project loads");
        assert_eq!(call(&*session, "JoinedLength"), 5.0, "{backend:?}");
        let qualified = call(&*session, "QualifiedDate");
        assert_eq!(qualified, call(&*session, "PlainDate"), "{backend:?}");
        assert_eq!(qualified, 43832.0, "{backend:?}");
    }
}

const MORE: &str = "Public Function Repeated() As Double
    Repeated = Len(VBA.String(3, \"x\")) + Len(VBA.Space(2)) + VBA.Asc(\"A\") + VBA.Year(DateSerial(2024, 5, 6))
End Function
Public Function HijriDay() As Double
    Calendar = 1
    HijriDay = VBA.Day(45126#) ' July 19, 2023 as a VBA date serial
    Calendar = 0
End Function
";

#[test]
fn library_qualified_string_math_and_date_functions_link() {
    for backend in support::backends() {
        let session = Provider::default()
            .load(
                &api::Project::module("Api", MORE),
                backend,
                api::HOST_API_ABI,
            )
            .expect("project loads");
        assert_eq!(
            call(&*session, "Repeated"),
            3.0 + 2.0 + 65.0 + 2024.0,
            "{backend:?}"
        );
        assert_eq!(call(&*session, "HijriDay"), 2.0, "{backend:?}");
    }
}

#[test]
fn safe_compilation_audits_and_denies_workbook_selected_native_type_libraries() {
    let safe =
        calcvba_hal::PolicyHost::safe(calcvba_hal::adapters::builder::HostBuilder::new().build());
    let audit = safe.audit();
    let mut project =
        api::Project::module("Api", "Public Function F() As Long\n F = 1\nEnd Function\n");
    project.references.push(api::TypeLibraryReference {
        name: "UntrustedReference".into(),
        libid: None,
        major: Some(1),
        minor: Some(0),
        lcid: None,
        import_library: Some("untrusted-workbook-reference.dll".into()),
    });
    let _compiled = Provider::with_host(safe.into_host()).compile(&project);
    let snapshot = audit.drain();
    assert!(
        snapshot
            .denied_set()
            .contains(calcvba_hal::Capability::ComActivate)
    );
    assert!(
        snapshot
            .records
            .iter()
            .any(|record| record.op.starts_with("typelib."))
    );
}

fn guarded_call(source: &str, expected: calcvba_hal::Capability) {
    use api::ProcedureKind;
    for backend in support::backends() {
        let host = calcvba_hal::PolicyHost::safe(
            calcvba_hal::adapters::builder::HostBuilder::new().build(),
        );
        let audit = host.audit();
        let project = api::Project::module(
            "Api",
            format!(
                "Public Function Probe() As Long\n Dim o As Object, x As Variant\n On Error Resume Next\n {source}\n Probe = Err.Number\nEnd Function\n"
            ),
        );
        let session = Provider::with_host(host.into_host())
            .load(&project, backend, api::HOST_API_ABI)
            .unwrap();
        let probe = session
            .bind("Api", "Probe", ProcedureKind::Function)
            .unwrap();
        let result = session.call_bound(&probe, &[], 10_000).unwrap();
        assert_eq!(
            result.as_i32(),
            Some(expected.safe_error().0),
            "{source} {backend:?}"
        );
        let log = audit.drain();
        assert_eq!(log.denied, 1, "{source} {backend:?} {:?}", log.records);
        assert!(log.denied_set().contains(expected));
    }
}

#[test]
fn guarded_getobject_checks_the_moniker_regardless_of_class_case() {
    for name in ["dnacalc.application", "DNACALC.Application"] {
        for args in [
            format!(r#""sample.dat", "{name}""#),
            format!(r#""{name}""#),
            format!(r#", "{name}""#),
        ] {
            guarded_call(
                &format!("Set o = GetObject({args})"),
                calcvba_hal::Capability::ComActivate,
            );
        }
    }
}

#[test]
fn guarded_interaction_shell_is_also_visible_to_lexical_triage() {
    let statement = r#"x = iNtErAcTiOn.ShElL("CalcVBA_Missing_Program")"#;
    guarded_call(statement, calcvba_hal::Capability::Process);
    let prediction = calcvba_lib::predicted_capabilities_lexical(&[statement]);
    assert!(
        prediction
            .capabilities
            .contains(&calcvba_hal::Capability::Process)
    );
}

#[test]
fn guarded_compilation_of_a_disguised_reference_never_uses_native_metadata() {
    for backend in support::backends() {
        let host = calcvba_hal::PolicyHost::safe(
            calcvba_hal::adapters::builder::HostBuilder::new().build(),
        );
        let audit = host.audit();
        let mut project = api::Project::module(
            "Api",
            "Public Function Probe() As Double\n Probe = 123\nEnd Function\n",
        );
        project.references.push(api::TypeLibraryReference {
            name: "Shell".into(),
            libid: Some("{420B2830-E718-11CF-893D-00A0C9054228}".into()),
            major: Some(1),
            minor: Some(0),
            lcid: None,
            import_library: Some("other-library.tlb".into()),
        });
        let session = Provider::with_host(host.into_host())
            .load(&project, backend, api::HOST_API_ABI)
            .unwrap();
        assert_eq!(call(&*session, "Probe"), 123.0);
        let log = audit.drain();
        assert!(
            log.denied > 0 && log.denied == log.total,
            "{backend:?} {:?}",
            log.records
        );
        assert!(log.records.iter().all(|r| r.op == "typelib.resolve"));
    }
}

#[test]
fn a_supplied_libid_cannot_be_redirected_by_a_coclass_name() {
    // Model a caller allowing lookup of a known LIBID. Stop before any OS access.
    let attempted = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let calls = attempted.clone();
    let _scope = calcvba_com::ComPolicyScope::enter(move |_, detail| {
        if detail == "Shell" {
            return Ok(());
        }
        calls.borrow_mut().push(detail.to_string());
        Err("no native lookup in this test".into())
    });
    let _identity =
        calcvba_com::resolve_known_typelib_identity(&calcvba_com::TypeLibResolveRequest {
            reference_name: "Shell".into(),
            requested_coclass: Some("Application".into()),
            libid_hint: Some("{420B2830-E718-11CF-893D-00A0C9054228}".into()),
            importlib_hint: None,
            major_version_hint: Some(1),
            minor_version_hint: Some(0),
            lcid_hint: None,
        });
    assert_eq!(
        &*attempted.borrow(),
        &["resolve_typelib_identity_from_registry"]
    );
}

#[cfg(windows)]
#[test]
fn registered_libid_stays_pinned_through_metadata_loading() {
    // A caller grants access to the Scripting library, even though the
    // project calls the reference WScript and asks for WScript.Shell.
    const ID: &str = "420B2830-E718-11CF-893D-00A0C9054228";
    let requests = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let log = requests.clone();
    let _scope = calcvba_com::ComPolicyScope::enter(move |op, detail| {
        log.borrow_mut().push((op, detail.to_owned()));
        if detail == "resolve_typelib_identity_from_prog_id"
            || op == "typelib.load.path"
            || (op == "typelib.load.registry"
                && !detail.trim_matches(['{', '}']).eq_ignore_ascii_case(ID))
        {
            return Err("outside the permitted library".into());
        }
        Ok(())
    });
    let request = calcvba_com::TypeLibResolveRequest {
        reference_name: "WScript".into(),
        requested_coclass: Some("Shell".into()),
        libid_hint: Some(format!("{{{ID}}}")),
        importlib_hint: Some("other-library.tlb".into()),
        major_version_hint: Some(1),
        minor_version_hint: Some(0),
        lcid_hint: Some(0),
    };
    let identity =
        calcvba_com::resolve_known_typelib_identity(&request).expect("Scripting Runtime");
    assert!(
        identity
            .libid
            .as_deref()
            .unwrap()
            .trim_matches(['{', '}'])
            .eq_ignore_ascii_case(ID)
    );
    let _metadata = calcvba_com::build_typelib_metadata(&identity);
    let _interface =
        calcvba_com::resolve_typelib_interface_metadata_from_identity(&identity, "IDictionary");
    let requests = requests.borrow();
    assert!(
        requests
            .iter()
            .all(|(op, detail)| *op != "typelib.load.path"
                && detail != "resolve_typelib_identity_from_prog_id"),
        "{requests:?}"
    );
    assert!(
        requests
            .iter()
            .filter(|(op, _)| *op == "typelib.load.registry")
            .count()
            >= 3,
        "{requests:?}"
    );
}
