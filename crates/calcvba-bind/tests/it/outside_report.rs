//! What the report says before a run about early-bound requests of a type library's objects.
use calcvba_com::{
    ComInterfaceIid, OptionalParamDefault, SourceTypeKind, TypeLibAppObject,
    TypeLibMemberInvokeKind, TypeLibMemberMetadata, TypeLibMetadataBlob, TypeLibParamType,
    TypeLibResolveRequest, TypeLibResolvedIdentity, TypeLibWireType,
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
        // `List` takes no argument and returns an array; `Itself` returns an object; `Put` takes
        // two required Variants, as `Dictionary.Add` does.
        let mut list = member("List", 8);
        let mut itself = member("Itself", 10);
        for (read, ty) in [
            (&mut list, TypeLibParamType::Variant),
            (&mut itself, TypeLibParamType::Object),
        ] {
            read.parameter_names.clear();
            read.parameter_optional.clear();
            read.parameter_optional_defaults.clear();
            read.parameter_wire_types.clear();
            read.parameter_iids.clear();
            read.parameter_types.clear();
            read.return_type = Some(ty);
            read.return_wire_type = Some(TypeLibWireType::Automation(ty));
        }
        let mut put = member("Put", 11);
        put.parameter_names = vec!["first".into(), "second".into()];
        put.parameter_optional = vec![false; 2];
        put.parameter_optional_defaults = vec![OptionalParamDefault::Required; 2];
        put.parameter_wire_types = vec![TypeLibWireType::Automation(TypeLibParamType::Variant); 2];
        put.parameter_iids = vec![None; 2];
        put.parameter_types = vec![TypeLibParamType::Variant; 2];
        let members = vec![
            member("BySlot", 7),
            by_id,
            member("PastTheEnd", 12),
            list,
            itself,
            put,
        ];
        Some(TypeLibMetadataBlob {
            constants: Default::default(),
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
            // `Thing` is also the library's application object, as DAO's `DBEngine` is.
            app_objects: vec![TypeLibAppObject {
                coclass: "Thing".into(),
                clsid: "{A1B2C3D4-0009-0002-0003-040506070809}".into(),
                creatable: true,
            }],
            extensible: false,
        })
    }
}

fn outside(host: Host) -> Vec<OutsideUse> {
    outside_of(
        host,
        "Sub Main()\n    Dim t As Outside.Thing, n As Long\n    Set t = New Outside.Thing\n    \
         n = t.BySlot(1)\n    n = t.ById(n)\n    n = t.PastTheEnd(3)\n    n = t.BySlot(2)\nEnd Sub\n",
    )
    .expect("the project binds")
}

fn outside_of(host: Host, source: &str) -> Result<Vec<OutsideUse>, String> {
    let mut manifest = source_manifest("Main", source);
    manifest.references.push(ProjectReference::TypeLibrary {
        name: "Outside".into(),
        guid: None,
        version_major: None,
        version_minor: None,
        lcid: None,
        import_lib: None,
    });
    let units = calcvba_bind::bind_projects_with_source_procedures(&[manifest], &Library)
        .map_err(|error| error.to_string())?;
    let programs: Vec<_> = units
        .iter()
        .map(|unit| calcvba_ir::elaborate::elaborate(&unit.core).expect("the project elaborates"))
        .collect();
    Ok(calcvba_bind::portability::check_programs(
        &programs.iter().collect::<Vec<_>>(),
        host,
        BrowserServices::default(),
    )
    .outside)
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

/// Only the instance a host may put in an application object's place is called by DISPID; what a
/// variable declared as that class holds answered `QueryInterface`, so its calls use the vtable
/// (dc-tkrb2). The class's name is that same instance, as in `DBEngine.OpenDatabase`.
#[test]
fn a_variable_of_an_application_objects_class_is_called_through_the_vtable() {
    let route = |body: &str| {
        let source = format!("Sub Main()\n    Dim n As Long\n{body}\nEnd Sub\n");
        let uses = outside_of(Host::Windows, &source).unwrap_or_else(|why| panic!("{body}: {why}"));
        call(&uses, "BySlot").route
    };
    let typed = "    Dim t As Outside.Thing\n    Set t = New Outside.Thing\n    n = t.BySlot(1)";
    assert_eq!(route(typed), Some(OutsideRoute::Vtable));
    // A `With` block holds its object as a variable does.
    let with = "    With Thing\n        n = .BySlot(1)\n    End With";
    assert_eq!(route(with), Some(OutsideRoute::Vtable));
    for instance in [
        "    n = BySlot(1)",
        "    n = Outside.BySlot(1)",
        "    n = Thing.BySlot(1)",
        "    n = Outside.Thing.BySlot(1)",
        "    Dim o As Outside.Thing\n    Set o = Thing\n    n = BySlot(1)",
    ] {
        assert_eq!(route(instance), Some(OutsideRoute::Dispatch), "{instance}");
    }
    // The project's own names come first.
    let own = "Private Thing As Long\nSub Main()\n    Thing = 3\nEnd Sub\n";
    let uses = outside_of(Host::Windows, own).expect("the project binds");
    assert!(uses.is_empty(), "{uses:?}");
}

/// Excel's compiler on a typed `Scripting.Dictionary` (16.0.20625, dc-z44a0): an index after a
/// member without parameters indexes what the member returns, and a required argument left empty
/// does not compile.
#[test]
fn arguments_of_an_early_call_follow_the_type_library() {
    let bind = |statement: &str| {
        outside_of(
            Host::Windows,
            &format!(
                "Sub Main()\n    Dim t As Outside.Thing, v As Variant\n    \
                 Set t = New Outside.Thing\n    {statement}\nEnd Sub\n"
            ),
        )
    };
    for statement in [
        "v = t.List(0)",
        "v = t.List()(0)",
        "v = t.Itself(\"a\")",
        "t.Put 1, 2",
    ] {
        let member = if statement.contains("List") {
            "List"
        } else if statement.contains("Itself") {
            "Itself"
        } else {
            "Put"
        };
        let uses = bind(statement).unwrap_or_else(|why| panic!("{statement}: {why}"));
        let arguments = if member == "Put" { 2 } else { 0 };
        assert_eq!(
            call(&uses, member).arguments.len(),
            arguments,
            "{statement}"
        );
    }
    for (statement, why) in [
        ("t.Put , 1", "Argument not optional: first"),
        ("t.Put 1", "Argument not optional: second"),
        ("v = t.BySlot(1, 2)", "Wrong number of arguments"),
    ] {
        let error = bind(statement).expect_err(statement);
        assert!(
            error.to_lowercase().contains(&why.to_lowercase()),
            "{statement}: {error}"
        );
    }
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
