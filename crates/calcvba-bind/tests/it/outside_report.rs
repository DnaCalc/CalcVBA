//! What the report says before a run about early-bound requests of a type library's objects.
use calcvba_com::{
    ComInterfaceIid, OptionalParamDefault, SourceTypeKind, TypeLibMemberInvokeKind,
    TypeLibMemberMetadata, TypeLibMetadataBlob, TypeLibParamType, TypeLibResolveRequest,
    TypeLibResolvedIdentity, TypeLibWireType,
};
use calcvba_symbol::portability::{
    BrowserServices, Host, OutsideArgument, OutsideRequest, OutsideRoute, OutsideUse, Support,
    source_manifest,
};
use calcvba_symbol::{TypeLibResolver, manifest::ProjectReference};

fn member(name: &str, slot: u16) -> TypeLibMemberMetadata {
    TypeLibMemberMetadata {
        name: name.into(),
        token: 100 + i32::from(slot),
        vtable_slot: Some(slot),
        requires_argument: false,
        invoke_kind: TypeLibMemberInvokeKind::Method,
        parameter_names: vec!["given".into()],
        parameter_optional: vec![false],
        parameter_optional_defaults: vec![OptionalParamDefault::Required],
        is_default_member: false,
        parameter_wire_types: vec![TypeLibWireType::Automation(TypeLibParamType::Long)],
        parameter_iids: vec![None],
        parameter_types: vec![TypeLibParamType::Long],
        return_type: Some(TypeLibParamType::Long),
        return_wire_type: Some(TypeLibWireType::Automation(TypeLibParamType::Long)),
        callconv_is_stdcall: true,
        is_dual: true,
        interface_iid: ComInterfaceIid::parse("{A1B2C3D4-0001-0002-0003-040506070809}"),
        source_typekind: Some(SourceTypeKind::Interface),
        vtable_slot_bound: Some(12),
    }
}

struct Library;
impl TypeLibResolver for Library {
    fn resolve(&self, request: &TypeLibResolveRequest) -> Option<TypeLibMetadataBlob> {
        if !request.reference_name.eq_ignore_ascii_case("Outside") {
            return None;
        }
        let mut by_id = member("ById", 9);
        by_id.vtable_slot = None;
        by_id.is_dual = false;
        by_id.source_typekind = Some(SourceTypeKind::Dispatch);
        let members = vec![member("BySlot", 7), by_id, member("PastTheEnd", 12)];
        Some(TypeLibMetadataBlob {
            constants: Vec::new(),
            identity: TypeLibResolvedIdentity {
                reference_name: request.reference_name.clone(),
                requested_coclass: request.requested_coclass.clone(),
                importlib: "outside".into(),
                libid: None,
                major_version: 1,
                minor_version: 0,
                lcid: None,
                cache_key: "outside-report".into(),
            },
            activation_prog_id: Some("Outside.Thing".into()),
            member_name_to_token: members.iter().map(|m| (m.name.clone(), m.token)).collect(),
            members,
            events: Vec::new(),
            coclass_names: vec!["Thing".into()],
            enum_type_names: Vec::new(),
            coclass_prog_ids: Vec::new(),
            app_objects: Vec::new(),
            extensible: false,
        })
    }
}

fn outside(host: Host) -> Vec<OutsideUse> {
    let mut manifest = source_manifest(
        "Main",
        "Sub Main()\n    Dim t As Outside.Thing, n As Long\n    Set t = New Outside.Thing\n    \
         n = t.BySlot(1)\n    n = t.ById(n)\n    n = t.PastTheEnd(3)\n    n = t.BySlot(2)\nEnd Sub\n",
    );
    manifest.references.push(ProjectReference::TypeLibrary {
        name: "Outside".into(),
        guid: None,
        version_major: None,
        version_minor: None,
        lcid: None,
        import_lib: None,
    });
    let units = calcvba_bind::bind_projects_with_source_procedures(&[manifest], &Library)
        .expect("the project binds");
    let programs: Vec<_> = units
        .iter()
        .map(|unit| calcvba_ir::elaborate::elaborate(&unit.core).expect("the project elaborates"))
        .collect();
    calcvba_bind::portability::check_programs(
        &programs.iter().collect::<Vec<_>>(),
        host,
        BrowserServices::default(),
    )
    .outside
}

fn call<'a>(uses: &'a [OutsideUse], member: &str) -> &'a OutsideUse {
    uses.iter()
        .find(|found| found.member.as_deref() == Some(member))
        .expect("the member is reported")
}

#[test]
fn an_early_call_says_whether_it_goes_through_the_vtable() {
    let uses = outside(Host::Windows);
    let by_slot = call(&uses, "BySlot");
    assert_eq!(by_slot.request, OutsideRequest::Call);
    assert_eq!(by_slot.early, Some(true));
    assert_eq!(by_slot.route, Some(OutsideRoute::Vtable));
    assert_eq!(by_slot.arguments, [OutsideArgument::Value]);
    let lines: Vec<_> = by_slot.sites.iter().map(|site| site.line).collect();
    assert_eq!(lines, [Some(4), Some(7)], "one use with two places");

    let by_id = call(&uses, "ById");
    assert_eq!(by_id.route, Some(OutsideRoute::Dispatch));
    assert_eq!(by_id.error, None);

    let refused = call(&uses, "PastTheEnd");
    assert_eq!((refused.route, refused.error), (None, Some(430)));
}

#[test]
fn a_host_without_com_says_the_class_cannot_be_made() {
    let uses = outside(Host::Linux);
    let made = uses
        .iter()
        .find(|found| found.request == OutsideRequest::Create)
        .expect("New is reported");
    assert_eq!(made.class.as_deref(), Some("Outside.Thing"));
    assert_eq!(made.support, Some(Support::Reject));
    assert_eq!(made.error, Some(429));
    let call = call(&uses, "BySlot");
    assert_eq!((call.route, call.support), (None, Some(Support::Reject)));
}

/// A run refuses only the procedures that need a missing library or do not compile, and says so
/// when they are called; the report covers the rest of the project as well.
#[test]
fn a_missing_library_leaves_the_other_procedures_explained() {
    use calcvba_symbol::manifest::{ModuleKind, ProjectKind};
    use calcvba_symbol::portability::EntryStatus;

    let mut manifest = source_manifest(
        "Main",
        "Option Explicit\nSub Needs()\n    Dim w As Missing.Widget\n    Set w = New Missing.Widget\n\
         End Sub\nSub Wrong()\n    undeclared = 1\nEnd Sub\nSub Fine()\n    Dim o As Object\n    \
         Set o = CreateObject(\"No.Such.Class\")\nEnd Sub\nSub CallsNeeds()\n    Needs\nEnd Sub\n",
    );
    manifest.project_kind = ProjectKind::Host;
    let mut document = manifest.modules[0].clone();
    document.module_name = "ThisWorkbook".into();
    document.module_kind = ModuleKind::Document;
    document.attributes = calcvba_symbol::manifest::ModuleAttributes::named("ThisWorkbook");
    document.source = "Sub Broken()\n    x = (1 +\nEnd Sub\n".into();
    manifest.modules.push(document);
    manifest.references.push(ProjectReference::TypeLibrary {
        name: "Missing".into(),
        guid: Some("{1967BEAC-A012-4000-8000-000000000001}".into()),
        version_major: Some(1),
        version_minor: Some(0),
        lcid: None,
        import_lib: None,
    });
    let report = calcvba_bind::portability::check_source_projects(&[manifest], Host::Linux)
        .expect("a report");
    assert!(report.effects_complete, "{report:#?}");
    let made: Vec<_> = report
        .outside
        .iter()
        .map(|found| (found.class.as_deref(), found.error))
        .collect();
    assert_eq!(made, [(Some("No.Such.Class"), Some(429))]);
    for (name, why) in [
        ("Needs", "Missing"),
        ("CallsNeeds", "Missing"),
        ("Wrong", "undeclared"),
        ("Broken", "ThisWorkbook"),
    ] {
        let entry = report
            .procedures
            .iter()
            .find(|entry| entry.procedure == name)
            .expect("the procedure is reported");
        assert_eq!(entry.status, EntryStatus::CannotRun, "{entry:?}");
        assert!(
            entry.must.iter().any(|effect| effect
                .detail
                .as_deref()
                .is_some_and(|detail| detail.contains(why))),
            "{entry:?}"
        );
    }
}
