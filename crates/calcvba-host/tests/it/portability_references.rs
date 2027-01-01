use calcvba_host::portability::{Host, Support, TypeLibraryState, Verdict};
use calcvba_host::provider::Provider;
use calcvba_host_api as api;

#[test]
fn dormant_unknown_references_are_visible_in_the_project_report() {
    let mut project = api::Project::module("Main", "Public Sub Answer()\nEnd Sub\n");
    for (name, libid) in [
        ("MissingControls", "{1967BEAC-A012-4000-8000-000000000001}"),
        ("MissingTools", "{1967BEAC-A012-4000-8000-000000000002}"),
    ] {
        let mut reference = api::TypeLibraryReference::named(name);
        reference.libid = Some(libid.into());
        project.references.push(reference);
    }

    let provider = Provider::default();
    for host in [Host::Linux, Host::Windows] {
        let report = provider.check_portability(&project, host).unwrap();
        assert_ne!(report.verdict, Verdict::Portable, "{report:#?}");
        let unavailable: Vec<_> = report
            .findings
            .iter()
            .filter(|finding| finding.feature == "Early-bound reference")
            .map(|finding| (finding.verdict, finding.detail.as_deref().unwrap()))
            .collect();
        assert_eq!(unavailable.len(), 2, "{report:#?}");
        assert_eq!(unavailable[0].0, Support::Reject);
        assert_eq!(unavailable[1].0, Support::Reject);
        assert!(unavailable[0].1.contains("MissingControls"));
        assert!(unavailable[1].1.contains("MissingTools"));
        assert_eq!(report.references.len(), 2);
        for (finding, reference) in report.references.iter().zip(&project.references) {
            assert_eq!(finding.name, reference.name);
            assert_eq!(finding.guid, reference.libid);
            assert_eq!(finding.state, TypeLibraryState::Unknown);
        }
    }
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn faithful_session_refuses_only_procedures_that_name_an_unknown_library() {
    use calcvba_host::portability::Mode;
    use calcvba_host_api::RuntimeProvider;

    let mut project = api::Project::module(
        "Main",
        r#"Option Explicit
Private entered As Long
Public Function Answer() As Long
    Answer = 42 + entered
End Function
Public Sub NeedLibrary()
    Dim widget As MissingControls.Widget
    entered = 1
    Set widget = New MissingControls.Widget
End Sub
"#,
    );
    let mut reference = api::TypeLibraryReference::named("MissingControls");
    reference.libid = Some("{1967BEAC-A012-4000-8000-000000000001}".into());
    project.references.push(reference);

    let provider = Provider::default().with_portability_mode(Mode::WindowsFaithful);
    for backend in [api::Backend::Interpreter, api::Backend::Jit] {
        let session = provider.load(&project, backend, api::HOST_API_ABI).unwrap();
        let answer = session
            .bind("Main", "Answer", api::ProcedureKind::Function)
            .unwrap();
        let needs_library = session
            .bind("Main", "NeedLibrary", api::ProcedureKind::Sub)
            .unwrap();
        let error = session.call_bound(&needs_library, &[], 10_000).unwrap_err();
        assert!(error.to_string().contains("MissingControls"), "{error}");
        assert_eq!(
            session.call_bound(&answer, &[], 10_000).unwrap(),
            api::Variant::from_i32(42)
        );
    }
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn faithful_session_refuses_unqualified_types_and_reads_of_affected_globals() {
    use calcvba_host::portability::Mode;
    use calcvba_host_api::RuntimeProvider;

    let mut project = api::Project::module(
        "Main",
        r#"Option Explicit
Public widget As New MissingControls.Widget
Private entered As Long
Public Function Answer() As Long
    Answer = 42 + entered
End Function
Public Sub LocalType()
    Dim button As Widget
    entered = 1
End Sub
Public Sub GlobalType()
    entered = 2
    Set Main.widget = Nothing
End Sub
Public Sub LocalObject()
    Dim widget As Collection
    Set widget = New Collection
    entered = widget.Count
End Sub
"#,
    );
    project.references = ["MissingControls", "MissingTools"]
        .into_iter()
        .map(api::TypeLibraryReference::named)
        .collect();
    let provider = Provider::default().with_portability_mode(Mode::WindowsFaithful);
    for backend in [api::Backend::Interpreter, api::Backend::Jit] {
        let session = provider.load(&project, backend, api::HOST_API_ABI).unwrap();
        for (procedure, expected) in [("LocalType", "widget"), ("GlobalType", "MissingControls")] {
            let bound = session
                .bind("Main", procedure, api::ProcedureKind::Sub)
                .unwrap();
            let error = session.call_bound(&bound, &[], 10_000).unwrap_err();
            assert!(error.to_string().contains(expected), "{error}");
            if procedure == "LocalType" {
                assert!(error.to_string().contains("MissingControls"), "{error}");
                assert!(error.to_string().contains("MissingTools"), "{error}");
            }
        }
        let local = session
            .bind("Main", "LocalObject", api::ProcedureKind::Sub)
            .unwrap();
        session.call_bound(&local, &[], 10_000).unwrap();
        let answer = session
            .bind("Main", "Answer", api::ProcedureKind::Function)
            .unwrap();
        assert_eq!(
            session.call_bound(&answer, &[], 10_000).unwrap(),
            api::Variant::from_i32(42)
        );
    }
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn faithful_session_refuses_a_resolved_class_field_with_an_unknown_type() {
    use calcvba_host::portability::Mode;
    use calcvba_host_api::RuntimeProvider;

    let mut project = api::Project::module(
        "Main",
        r#"Option Explicit
Private entered As Long
Public Function Answer() As Long
    Answer = 42 + entered
End Function
Public Sub UsesField()
    Dim holder As WidgetHolder
    Set holder = New WidgetHolder
    entered = 1
    Set holder.Widget = Nothing
End Sub
"#,
    );
    project.modules.push(api::SourceModule {
        name: "WidgetHolder".into(),
        source: "Option Explicit\nPublic Widget As MissingControls.Widget\n".into(),
    });
    project
        .references
        .push(api::TypeLibraryReference::named("MissingControls"));
    let provider = Provider::default()
        .with_class_modules(vec!["WidgetHolder".into()])
        .with_portability_mode(Mode::WindowsFaithful);
    for backend in [api::Backend::Interpreter, api::Backend::Jit] {
        let session = provider.load(&project, backend, api::HOST_API_ABI).unwrap();
        let affected = session
            .bind("Main", "UsesField", api::ProcedureKind::Sub)
            .unwrap();
        let error = session.call_bound(&affected, &[], 10_000).unwrap_err();
        assert!(error.to_string().contains("MissingControls"), "{error}");
        let answer = session
            .bind("Main", "Answer", api::ProcedureKind::Function)
            .unwrap();
        assert_eq!(
            session.call_bound(&answer, &[], 10_000).unwrap(),
            api::Variant::from_i32(42)
        );
    }
}

/// VBScript_RegExp_55 is implemented off Windows (`PORTABLE_EXECUTION.md` 5.2): with no
/// registered type library, its classes are the engine's RegExp, as `CreateObject
/// ("VBScript.RegExp")` already is, so early-bound code compiles and runs.
#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn early_bound_vbscript_regexp_runs_on_the_engine_regexp() {
    use calcvba_host::portability::Mode;
    use calcvba_host_api::RuntimeProvider;

    let mut project = api::Project::module(
        "Main",
        r#"Option Explicit
Public Function Matches() As String
    Dim re As New VBScript_RegExp_55.RegExp
    Dim found As VBScript_RegExp_55.MatchCollection
    Dim m As VBScript_RegExp_55.Match
    Dim parts As VBScript_RegExp_55.SubMatches
    re.Pattern = "(a+)(t?)"
    re.Global = True
    Set found = re.Execute("caat baa")
    For Each m In found
        Set parts = m.SubMatches
        Matches = Matches & m.Value & ":" & m.FirstIndex & ":" & parts(0) & ","
    Next
    Matches = Matches & found.Count & "|" & re.Test("xyz") & "|" & re.Replace("caat", "o")
End Function
"#,
    );
    let mut reference = api::TypeLibraryReference::named("VBScript_RegExp_55");
    reference.libid = Some("{3F4DACA7-160D-11D2-A8E9-00104B365C9F}".into());
    project.references.push(reference);
    let provider = Provider::default().with_portability_mode(Mode::WindowsFaithful);
    for backend in [api::Backend::Interpreter, api::Backend::Jit] {
        let session = provider.load(&project, backend, api::HOST_API_ABI).unwrap();
        let matches = session
            .bind("Main", "Matches", api::ProcedureKind::Function)
            .unwrap();
        assert_eq!(
            session.call_bound(&matches, &[], 10_000).unwrap(),
            api::Variant::from_string("aat:1:aa,aa:6:aa,2|False|co"),
            "{backend:?}"
        );
    }
}

/// `RegExp` without its library's name is still the referenced VBScript_RegExp_55 class when the
/// project also references a library this host lacks or serves only in part.
#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn an_unqualified_regexp_resolves_beside_an_unavailable_library() {
    use calcvba_host::portability::Mode;
    use calcvba_host_api::RuntimeProvider;

    let mut project = api::Project::module(
        "Main",
        r#"Option Explicit
Private Function First(re As RegExp, text As String) As String
    Dim found As MatchCollection
    Dim m As Match
    Set found = re.Execute(text)
    Set m = found(0)
    First = m.Value
End Function
Public Function Matches() As String
    Dim re As New RegExp
    Dim other As RegExp
    re.Pattern = "a+"
    Set other = New RegExp
    other.Pattern = "t"
    Matches = First(re, "caat") & First(other, "caat")
End Function
"#,
    );
    for (name, guid) in [
        ("Scripting", "{420B2830-E718-11CF-893D-00A0C9054228}"),
        (
            "VBScript_RegExp_55",
            "{3F4DACA7-160D-11D2-A8E9-00104B365C9F}",
        ),
        ("MissingControls", "{11111111-2222-3333-4444-555555555555}"),
    ] {
        let mut reference = api::TypeLibraryReference::named(name);
        reference.libid = Some(guid.into());
        project.references.push(reference);
    }
    let provider = Provider::default().with_portability_mode(Mode::WindowsFaithful);
    for backend in [api::Backend::Interpreter, api::Backend::Jit] {
        let session = provider.load(&project, backend, api::HOST_API_ABI).unwrap();
        let matches = session
            .bind("Main", "Matches", api::ProcedureKind::Function)
            .unwrap();
        assert_eq!(
            session.call_bound(&matches, &[], 10_000).unwrap(),
            api::Variant::from_string("aat"),
            "{backend:?}"
        );
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod types_only {
    use super::*;
    use calcvba_com::{
        OptionalParamDefault, SourceTypeKind, TypeLibMemberInvokeKind as Kind,
        TypeLibMemberMetadata, TypeLibMetadataBlob, TypeLibParamType as Ty, TypeLibResolveRequest,
        TypeLibResolvedIdentity, TypeLibWireType,
    };
    use calcvba_host::portability::Mode;
    use calcvba_host_api::RuntimeProvider;
    use calcvba_symbol::TypeLibResolver;
    use std::rc::Rc;

    /// Descriptor-only library: the class has types but no registered server here.
    struct TypesOnlyWidgets;
    impl TypeLibResolver for TypesOnlyWidgets {
        fn resolve(&self, request: &TypeLibResolveRequest) -> Option<TypeLibMetadataBlob> {
            if request.reference_name != "Widgets" {
                return None;
            }
            let member = TypeLibMemberMetadata {
                name: "Count".into(),
                token: 1,
                vtable_slot: Some(7),
                requires_argument: false,
                invoke_kind: Kind::PropertyGet,
                parameter_names: vec![],
                parameter_optional: vec![],
                parameter_optional_defaults: Vec::<OptionalParamDefault>::new(),
                is_default_member: false,
                parameter_wire_types: vec![],
                parameter_iids: vec![],
                parameter_types: vec![],
                return_type: Some(Ty::Long),
                return_wire_type: Some(TypeLibWireType::Automation(Ty::Long)),
                callconv_is_stdcall: true,
                is_dual: true,
                interface_iid: None,
                source_typekind: Some(SourceTypeKind::Interface),
                vtable_slot_bound: Some(7),
            };
            Some(TypeLibMetadataBlob {
                constants: Default::default(),
                identity: TypeLibResolvedIdentity {
                    reference_name: request.reference_name.clone(),
                    requested_coclass: request.requested_coclass.clone(),
                    importlib: "descriptor".into(),
                    libid: request.libid_hint.clone(),
                    major_version: 1,
                    minor_version: 0,
                    lcid: None,
                    cache_key: "types-only-widgets".into(),
                },
                activation_prog_id: Some("Widgets.Widget".into()),
                member_name_to_token: vec![("Count".into(), 1)],
                members: vec![member],
                events: vec![],
                coclass_names: vec!["Widget".into()],
                enum_type_names: Vec::new(),
                coclass_prog_ids: vec![("Widget".into(), "Widgets.Widget".into())],
                app_objects: Vec::new(),
                extensible: false,
            })
        }
    }

    #[test]
    fn early_bound_types_compile_and_creation_raises_429() {
        let mut project = api::Project::module(
            "Main",
            r#"Option Explicit
Private entered As Long
Public Function Answer() As Long
    Dim w As Widgets.Widget
    Answer = 42
End Function
Public Function Create() As Long
    Dim w As Widgets.Widget
    entered = 1
    Set w = New Widgets.Widget
    Create = w.Count
End Function
"#,
        );
        let mut reference = api::TypeLibraryReference::named("Widgets");
        reference.libid = Some("{1967BEAC-A012-4000-8000-000000000003}".into());
        project.references.push(reference);
        let provider = Provider::default()
            .with_portability_mode(Mode::WindowsFaithful)
            .with_type_libraries(Rc::new(TypesOnlyWidgets));
        for backend in [api::Backend::Interpreter, api::Backend::Jit] {
            let session = provider.load(&project, backend, api::HOST_API_ABI).unwrap();
            let answer = session
                .bind("Main", "Answer", api::ProcedureKind::Function)
                .unwrap();
            assert_eq!(
                session.call_bound(&answer, &[], 10_000).unwrap(),
                api::Variant::from_i32(42)
            );
            let create = session
                .bind("Main", "Create", api::ProcedureKind::Function)
                .unwrap();
            let error = session.call_bound(&create, &[], 10_000).unwrap_err();
            assert!(error.to_string().contains("429"), "{error}");
        }
    }
}
