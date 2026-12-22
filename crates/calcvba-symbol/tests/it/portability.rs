use calcvba_symbol::{
    manifest::{ProjectKind, ProjectReference, SymbolProjectManifest},
    portability::{Host, Support, Verdict, check_project},
};

#[test]
fn office_default_references_use_host_services() {
    let project = SymbolProjectManifest {
        project_name: "Book".into(),
        project_kind: ProjectKind::Host,
        modules: Vec::new(),
        references: [
            ("stdole", "00020430-0000-0000-C000-000000000046"),
            ("Office", "2DF8D04C-5BFA-101B-BDE5-00AA0044DE52"),
        ]
        .into_iter()
        .map(|(name, guid)| ProjectReference::TypeLibrary {
            name: name.into(),
            guid: Some(guid.into()),
            version_major: None,
            version_minor: None,
            lcid: None,
            import_lib: None,
        })
        .collect(),
        reference_projects: Vec::new(),
        conditional_constants: Default::default(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    };
    let report = check_project(&[project], Host::Linux).unwrap();
    assert_eq!(report.verdict, Verdict::HostDependentValues);
    assert_eq!(report.findings.len(), 2);
    assert!(
        report
            .findings
            .iter()
            .all(|finding| finding.verdict == Support::Host)
    );
}

/// MSForms is the UserForms library every form project references (1,466 of 3,901 readable
/// corpus projects, `corpus-vba-census.md`; the second GUID is the census's other MSForms
/// key). The form host supplies it, as it supplies UserForms, so the reference follows the
/// UserForms row instead of reading as an unknown library on every host.
#[test]
fn msforms_reference_is_supplied_by_the_form_host() {
    use calcvba_symbol::manifest::{ModuleAttributes, ModuleKind, ModuleUnit};
    use calcvba_symbol::portability::TypeLibraryState;

    for guid in [
        "{0D452EE1-E08F-101A-852E-02608C4D0BB4}",
        "{92C78480-A79F-11D0-8ADF-00A0C91110EB}",
    ] {
        let project = SymbolProjectManifest {
            project_name: "Book".into(),
            project_kind: ProjectKind::Host,
            modules: vec![ModuleUnit {
                module_name: "M".into(),
                module_kind: ModuleKind::Procedural,
                attributes: ModuleAttributes::named("M"),
                source: "Public Function Answer() As Long\nAnswer = 42\nEnd Function\n".into(),
            }],
            references: vec![ProjectReference::TypeLibrary {
                name: "MSForms".into(),
                guid: Some(guid.into()),
                version_major: Some(2),
                version_minor: Some(0),
                lcid: Some(0),
                import_lib: None,
            }],
            reference_projects: Vec::new(),
            conditional_constants: Default::default(),
            conditional_compilation_target: Default::default(),
            codepage: None,
        };
        for (host, support, verdict, state) in [
            (
                Host::Windows,
                Support::Host,
                Verdict::HostDependentValues,
                TypeLibraryState::Implemented,
            ),
            (
                Host::MacOs,
                Support::Host,
                Verdict::HostDependentValues,
                TypeLibraryState::Implemented,
            ),
            (
                Host::Linux,
                Support::Host,
                Verdict::HostDependentValues,
                TypeLibraryState::Implemented,
            ),
            (
                Host::Browser,
                Support::Host,
                Verdict::HostDependentValues,
                TypeLibraryState::Implemented,
            ),
            (
                Host::Wasi,
                Support::Reject,
                Verdict::NeedsWindows,
                TypeLibraryState::Unknown,
            ),
        ] {
            let report = check_project(std::slice::from_ref(&project), host).unwrap();
            assert_eq!(report.verdict, verdict, "{guid} {host:?}: {report:#?}");
            let reference = report
                .findings
                .iter()
                .find(|finding| finding.feature == "Early-bound reference")
                .unwrap();
            assert_eq!(reference.verdict, support, "{guid} {host:?}");
            assert_eq!(report.references.len(), 1);
            assert_eq!(report.references[0].state, state, "{guid} {host:?}");
        }
    }
}

#[test]
fn browser_reports_missing_modal_and_file_services() {
    use calcvba_symbol::portability::check_source;
    let report = check_source(
        "M",
        r#"
Sub Main()
    MsgBox "hello"
    Dim answer As String
    answer = InputBox("value")
    Open "C:\probe.txt" For Input As #1
    SaveSetting "Probe", "State", "Value", answer
End Sub
"#,
        Host::Browser,
    )
    .unwrap();
    for feature in ["MsgBox", "InputBox", "Open", "SaveSetting"] {
        assert!(
            report
                .findings
                .iter()
                .any(|use_| use_.feature == feature && use_.verdict == Support::Reject),
            "{feature}: {report:?}"
        );
    }
}

#[test]
fn shadowing_across_modules_enums_projects_and_qualifiers_suppresses_false_library_hits() {
    use calcvba_symbol::manifest::{
        ModuleAttributes, ModuleKind, ModuleUnit, ReferencedProjectManifest,
    };

    let helper_project = SymbolProjectManifest {
        project_name: "HelperLib".into(),
        project_kind: ProjectKind::Library,
        modules: vec![
            ModuleUnit {
                module_name: "PublicHelpers".into(),
                module_kind: ModuleKind::Procedural,
                attributes: ModuleAttributes::named("PublicHelpers"),
                source: "Public Const Dir = \"local\"\n\
                         Public Enum CustomMode\n\
                             Shell = 1\n\
                         End Enum\n"
                    .into(),
            },
            ModuleUnit {
                module_name: "HiddenHelpers".into(),
                module_kind: ModuleKind::Procedural,
                attributes: ModuleAttributes::named("HiddenHelpers"),
                source: "Option Private Module\n\
                         Public Function Environ(ByVal x As String) As String\n\
                             Environ = x\n\
                         End Function\n"
                    .into(),
            },
        ],
        references: Vec::new(),
        reference_projects: Vec::new(),
        conditional_constants: Default::default(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    };

    let main_project = SymbolProjectManifest {
        project_name: "MainProj".into(),
        project_kind: ProjectKind::Source,
        modules: vec![
            ModuleUnit {
                module_name: "SharedVars".into(),
                module_kind: ModuleKind::Procedural,
                attributes: ModuleAttributes::named("SharedVars"),
                source: "Public Now As Long\n\
                         Public Enum LocalFlags\n\
                             SendKeys = 2\n\
                         End Enum\n"
                    .into(),
            },
            ModuleUnit {
                module_name: "Main".into(),
                module_kind: ModuleKind::Procedural,
                attributes: ModuleAttributes::named("Main"),
                source: "Sub Test()\n\
                             Dim FileSystem As Object\n\
                             Dim x As Variant\n\
                             x = Dir\n\
                             x = Shell\n\
                             x = Now\n\
                             x = SendKeys\n\
                             x = FileSystem.Kill\n\
                             x = Environ(\"PATH\")\n\
                             x = VBA.FileSystem.Dir(\"a\")\n\
                         End Sub\n"
                    .into(),
            },
        ],
        references: vec![ProjectReference::Project {
            referenced_project_name: "HelperLib".into(),
        }],
        reference_projects: vec![ReferencedProjectManifest {
            conditional_constants: Default::default(),
            project_name: helper_project.project_name.clone(),
            project_kind: helper_project.project_kind,
            modules: helper_project.modules.clone(),
            conditional_compilation_target: None,
        }],
        conditional_constants: Default::default(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    };

    let report = check_project(&[helper_project, main_project], Host::Linux).unwrap();
    let main_findings: Vec<_> = report
        .findings
        .iter()
        .filter(|f| f.project == "MainProj" && f.module.as_deref() == Some("Main"))
        .collect();

    // Shadowed symbols (Dir, Shell, Now, SendKeys, local FileSystem.Kill) must NOT be flagged.
    for shadowed in ["Shell", "Now", "SendKeys", "Kill"] {
        assert!(
            !main_findings.iter().any(|f| f.feature == shadowed),
            "shadowed {shadowed} should not be reported: {main_findings:#?}"
        );
    }
    // Only the explicitly VBA-qualified Dir on line 10 should be reported, not line 4.
    let dir_lines: Vec<_> = main_findings
        .iter()
        .filter(|f| f.feature == "Dir")
        .map(|f| f.line)
        .collect();
    assert_eq!(dir_lines, vec![Some(10)], "{main_findings:#?}");
    // Option Private Module in HelperLib does NOT shadow Environ in MainProj.
    assert!(
        main_findings
            .iter()
            .any(|f| f.feature == "Environ" && f.line == Some(9)),
        "expected Environ on line 9: {main_findings:#?}"
    );
}

#[test]
fn error_lock_unlock_and_createobject_const_and_servername_are_classified() {
    use calcvba_symbol::portability::check_source;

    let report = check_source(
        "M",
        "Private Const DICT_PROG = \"Scripting.Dictionary\"\n\
         Sub Main()\n\
             Error 5\n\
             Lock #1\n\
             Unlock #1\n\
             Dim a As Object, b As Object, c As Object\n\
             Set a = CreateObject(DICT_PROG)\n\
             Set b = CreateObject((\"Scripting.Dictionary\"))\n\
             Set c = CreateObject(\"Scripting.Dictionary\", \"remote-server\")\n\
             Call CreateObject(DICT_PROG)\n\
             Set a = GetObject(\"New:{1C3B4210-F441-11CE-B9EA-00AA006B1A69}\")\n\
             Set a = GetObject(\"New:{00000000-0000-0000-0000-000000000001}\")\n\
         End Sub\n",
        Host::Linux,
    )
    .unwrap();

    for (feature, line, verdict) in [
        ("Error", 3, Support::Native),
        ("Lock", 4, Support::Shim),
        ("Unlock", 5, Support::Shim),
        ("CreateObject", 7, Support::Replace),
        ("CreateObject", 8, Support::Replace),
        ("CreateObject", 9, Support::Reject),
        ("CreateObject", 10, Support::Replace),
        ("GetObject", 11, Support::Replace),
        ("GetObject", 12, Support::Reject),
    ] {
        assert!(
            report
                .findings
                .iter()
                .any(|f| { f.feature == feature && f.line == Some(line) && f.verdict == verdict }),
            "missing ({feature}, line {line}, {verdict:?}) in {:#?}",
            report.findings
        );
    }
}

#[test]
fn early_bound_scripting_reference_distinguishes_portable_dictionary_from_other_classes() {
    use calcvba_symbol::manifest::{ModuleAttributes, ModuleKind, ModuleUnit};

    let make_project = |source: &str| SymbolProjectManifest {
        project_name: "P".into(),
        project_kind: ProjectKind::Source,
        modules: vec![ModuleUnit {
            module_name: "M".into(),
            module_kind: ModuleKind::Procedural,
            attributes: ModuleAttributes::named("M"),
            source: source.into(),
        }],
        references: vec![ProjectReference::TypeLibrary {
            name: "Scripting".into(),
            guid: Some("{420B2830-E718-11CF-893D-00A0C9054228}".into()),
            version_major: Some(1),
            version_minor: Some(0),
            lcid: Some(0),
            import_lib: None,
        }],
        reference_projects: Vec::new(),
        conditional_constants: Default::default(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    };

    let dict_only = check_project(
        &[make_project(
            "Sub Main()\nDim d As New Scripting.Dictionary\nd.Add \"a\", 1\nEnd Sub\n",
        )],
        Host::Linux,
    )
    .unwrap();
    assert_eq!(
        dict_only.verdict,
        Verdict::PortableWithShims,
        "{dict_only:#?}"
    );
    assert!(
        dict_only
            .findings
            .iter()
            .any(|f| f.feature == "Early-bound reference" && f.verdict == Support::Replace),
        "{dict_only:#?}"
    );

    // The file-system classes are the portable FileSystemObject's off Windows.
    let text_stream = check_project(
        &[make_project(
            "Sub Main()\nDim ts As Scripting.TextStream\nDim f As File\nEnd Sub\n",
        )],
        Host::Linux,
    )
    .unwrap();
    assert_eq!(
        text_stream.verdict,
        Verdict::PortableWithShims,
        "{text_stream:#?}"
    );
    assert!(
        text_stream
            .findings
            .iter()
            .any(|f| f.feature == "Early-bound reference" && f.verdict == Support::Replace),
        "{text_stream:#?}"
    );

    // A class the reference pages do not list stays with the Scripting runtime.
    let encoder = check_project(
        &[make_project(
            "Sub Main()\nDim e As Scripting.Encoder\nEnd Sub\n",
        )],
        Host::Linux,
    )
    .unwrap();
    assert_eq!(encoder.verdict, Verdict::NeedsWindows, "{encoder:#?}");

    // Drives, and the library's enumerations as types (dc-8svfs.8).
    for source in [
        "Sub Main()\nDim d As Scripting.Drive\nEnd Sub\n",
        "Sub Main()\nDim d As Drive\nEnd Sub\n",
        "Sub Main()\nDim ds As Scripting.Drives\nEnd Sub\n",
        "Sub Main()\nDim m As Scripting.IOMode\nEnd Sub\n",
        "Sub Main()\nDim fso As New Scripting.FileSystemObject\nDebug.Print fso.GetDrive(\"C:\").FreeSpace\nEnd Sub\n",
        "Sub Main()\nDim fso As New FileSystemObject, v As Variant\nFor Each v In fso.Drives\nNext\nEnd Sub\n",
    ] {
        let drive = check_project(&[make_project(source)], Host::Linux).unwrap();
        assert_eq!(
            drive.verdict,
            Verdict::PortableWithShims,
            "{source}: {drive:#?}"
        );
    }

    // The standard streams and file versions are Windows'.
    let version = check_project(
        &[make_project(
            "Sub Main()\nDim fso As New Scripting.FileSystemObject\nDebug.Print fso.GetFileVersion(\"a\")\nEnd Sub\n",
        )],
        Host::Linux,
    )
    .unwrap();
    assert_eq!(version.verdict, Verdict::NeedsWindows, "{version:#?}");

    // A project's own Drive class or Drives member is not the Scripting one.
    let own = check_project(
        &[make_project(
            "Type Drive\nLetter As String\nEnd Type\nFunction Drives() As Long\nEnd Function\n\
             Sub Main()\nDim d As Drive\nDim fso As New Scripting.FileSystemObject\n\
             Debug.Print fso.FileExists(\"x\"), Drives\nEnd Sub\n",
        )],
        Host::Linux,
    )
    .unwrap();
    assert_eq!(own.verdict, Verdict::PortableWithShims, "{own:#?}");
}

/// MSXML2, ADODB and IWshRuntimeLibrary are the portable classes off Windows for a project that
/// names only those of them the engine serves (dc-8svfs.8).
#[test]
fn early_bound_references_are_portable_where_the_engine_serves_the_classes_they_name() {
    use calcvba_symbol::manifest::{ModuleAttributes, ModuleKind, ModuleUnit};

    let check = |library: &str, id: &str, major: u16, body: &str, host| {
        let project = SymbolProjectManifest {
            project_name: "P".into(),
            project_kind: ProjectKind::Source,
            modules: vec![ModuleUnit {
                module_name: "M".into(),
                module_kind: ModuleKind::Procedural,
                attributes: ModuleAttributes::named("M"),
                source: format!("Sub Main()\n{body}\nEnd Sub\n"),
            }],
            references: vec![ProjectReference::TypeLibrary {
                name: library.into(),
                guid: Some(format!("{{{id}}}")),
                version_major: Some(major),
                version_minor: Some(0),
                lcid: Some(0),
                import_lib: None,
            }],
            reference_projects: Vec::new(),
            conditional_constants: Default::default(),
            conditional_compilation_target: Default::default(),
            codepage: None,
        };
        let report = check_project(&[project], host).unwrap();
        report
            .findings
            .iter()
            .find(|finding| finding.feature == "Early-bound reference")
            .unwrap()
            .verdict
    };
    let msxml = "F5078F18-C551-11D3-89B9-0000F81FE221";
    let ado = "B691E011-1797-432E-907A-4D8C69339129";
    let ado_28 = "EF53050B-882E-4776-B643-EDA472E8E3F2";
    let wsh = "F935DC20-1CF0-11D0-ADB9-00C04FD58A0B";
    for (library, id, major, body, verdict) in [
        (
            "MSXML2",
            msxml,
            6,
            "Dim d As New MSXML2.DOMDocument60",
            Support::Replace,
        ),
        (
            "MSXML2",
            msxml,
            3,
            "Dim d As MSXML2.DOMDocument",
            Support::Replace,
        ),
        (
            "MSXML2",
            msxml,
            6,
            "Dim n As IXMLDOMNode, t As DOMNodeType",
            Support::Replace,
        ),
        (
            "MSXML2",
            msxml,
            6,
            "Dim h As New MSXML2.XMLHTTP60",
            Support::Reject,
        ),
        ("MSXML2", msxml, 3, "Dim h As XMLHTTP", Support::Reject),
        (
            "MSXML2",
            msxml,
            6,
            "Dim d As MSXML2.DOMDocument60\nd.transformNode d",
            Support::Reject,
        ),
        // Version 6.0's library has no DOMDocument, and version 4.0 is not served.
        (
            "MSXML2",
            msxml,
            6,
            "Dim d As MSXML2.DOMDocument",
            Support::Reject,
        ),
        (
            "MSXML2",
            msxml,
            4,
            "Dim d As MSXML2.DOMDocument40",
            Support::Reject,
        ),
        (
            "ADODB",
            ado,
            6,
            "Dim s As ADODB.Stream\nSet s = New Stream",
            Support::Replace,
        ),
        (
            "ADODB",
            ado_28,
            2,
            "Dim s As ADODB.Stream, t As StreamTypeEnum",
            Support::Replace,
        ),
        (
            "ADODB",
            ado,
            6,
            "Dim s As ADODB.Stream, c As ADODB.Connection",
            Support::Reject,
        ),
        ("ADODB", ado, 6, "Dim r As Recordset", Support::Reject),
        (
            "IWshRuntimeLibrary",
            wsh,
            1,
            "Dim s As New WshShell",
            Support::Replace,
        ),
        (
            "IWshRuntimeLibrary",
            wsh,
            1,
            "Dim f As IWshRuntimeLibrary.FileSystemObject",
            Support::Replace,
        ),
        (
            "IWshRuntimeLibrary",
            wsh,
            1,
            "Dim s As New WshShell\ns.RegRead \"x\"",
            Support::Reject,
        ),
    ] {
        for (host, expected) in [
            (Host::Windows, Support::Native),
            (Host::MacOs, verdict),
            (Host::Linux, verdict),
            // The browser has none of these classes.
            (Host::Browser, Support::Reject),
        ] {
            assert_eq!(
                check(library, id, major, body, host),
                expected,
                "{library} {major} on {host:?}: {body}"
            );
        }
    }
}

/// VBScript_RegExp_55 is the registered library on Windows and the engine's RegExp elsewhere
/// (`PORTABLE_EXECUTION.md` 5.2: implemented).
#[test]
fn vbscript_regexp_reference_is_implemented_on_every_host() {
    use calcvba_symbol::manifest::{ModuleAttributes, ModuleKind, ModuleUnit};
    use calcvba_symbol::portability::TypeLibraryState;

    let project = SymbolProjectManifest {
        project_name: "Book".into(),
        project_kind: ProjectKind::Source,
        modules: vec![ModuleUnit {
            module_name: "M".into(),
            module_kind: ModuleKind::Procedural,
            attributes: ModuleAttributes::named("M"),
            source: "Public Function Test() As Boolean\nDim re As New VBScript_RegExp_55.RegExp\nre.Pattern = \"a\"\nTest = re.Test(\"cat\")\nEnd Function\n".into(),
        }],
        references: vec![ProjectReference::TypeLibrary {
            name: "VBScript_RegExp_55".into(),
            guid: Some("{3F4DACA7-160D-11D2-A8E9-00104B365C9F}".into()),
            version_major: Some(5),
            version_minor: Some(5),
            lcid: Some(0),
            import_lib: None,
        }],
        reference_projects: Vec::new(),
        conditional_constants: Default::default(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    };
    for (host, support, verdict) in [
        (Host::Windows, Support::Native, Verdict::Portable),
        (Host::MacOs, Support::Replace, Verdict::PortableWithShims),
        (Host::Linux, Support::Replace, Verdict::PortableWithShims),
        (Host::Wasi, Support::Replace, Verdict::PortableWithShims),
        (Host::Browser, Support::Replace, Verdict::PortableWithShims),
    ] {
        let report = check_project(std::slice::from_ref(&project), host).unwrap();
        assert_eq!(report.verdict, verdict, "{host:?}: {report:#?}");
        let reference = report
            .findings
            .iter()
            .find(|finding| finding.feature == "Early-bound reference")
            .unwrap();
        assert_eq!(reference.verdict, support, "{host:?}");
        assert_eq!(report.references[0].state, TypeLibraryState::Implemented);
    }
}

/// Libraries that Windows or Office install (census GUIDs) are there on Windows, where the
/// registered library is used as Excel uses it; elsewhere they stay unknown until a
/// descriptor or replacement exists, as it does for some.
#[test]
fn windows_and_office_libraries_are_native_on_windows_only() {
    use calcvba_symbol::portability::TypeLibraryState;

    for (name, guid) in [
        ("VBIDE", "{0002E157-0000-0000-C000-000000000046}"),
        ("RefEdit", "{00024517-0000-0000-C000-000000000046}"),
        ("MSXML2", "{F5078F18-C551-11D3-89B9-0000F81FE221}"),
        ("ADODB", "{B691E011-1797-432E-907A-4D8C69339129}"),
        ("WinHttp", "{662901FC-6951-4854-9EB2-D9A2570F2B2E}"),
        ("MSHTML", "{3050F1C5-98B5-11CF-BB82-00AA00BDCE0B}"),
        (
            "IWshRuntimeLibrary",
            "{F935DC20-1CF0-11D0-ADB9-00C04FD58A0B}",
        ),
        ("SHDocVw", "{EAB22AC0-30C1-11CF-A7EB-0000C05BAE0B}"),
    ] {
        let off_windows = match name {
            "MSXML2" | "ADODB" | "IWshRuntimeLibrary" => (
                Host::Linux,
                Support::Replace,
                Verdict::PortableWithShims,
                TypeLibraryState::Implemented,
            ),
            _ => (
                Host::Linux,
                Support::Reject,
                Verdict::NeedsWindows,
                TypeLibraryState::Unknown,
            ),
        };
        let project = SymbolProjectManifest {
            project_name: "Book".into(),
            project_kind: ProjectKind::Host,
            modules: Vec::new(),
            references: vec![ProjectReference::TypeLibrary {
                name: name.into(),
                guid: Some(guid.into()),
                version_major: None,
                version_minor: None,
                lcid: None,
                import_lib: None,
            }],
            reference_projects: Vec::new(),
            conditional_constants: Default::default(),
            conditional_compilation_target: Default::default(),
            codepage: None,
        };
        for (host, support, verdict, state) in [
            (
                Host::Windows,
                Support::Native,
                Verdict::Portable,
                TypeLibraryState::Implemented,
            ),
            off_windows,
        ] {
            let report = check_project(std::slice::from_ref(&project), host).unwrap();
            assert_eq!(report.verdict, verdict, "{name} {host:?}");
            assert_eq!(report.findings[0].verdict, support, "{name} {host:?}");
            assert_eq!(report.references[0].state, state, "{name} {host:?}");
        }
    }
}

/// The report reads a workbook with the compiler's parser: `!name` starts a statement wherever
/// one can start (dc-z07hc), and a name may begin with any letter.
#[test]
fn a_bang_member_in_a_with_block_is_no_parse_error() {
    use calcvba_symbol::portability::check_source;
    let source = "Sub Store(rs As Object, items As Object)\n\
With rs\n.AddNew\n!Date = Now\n!Code = !Other + 1\nSet !Field = items\n!Code.Value = 1\n\
![Two Words] = 2\n!A!B = 3: !Name = 4\n10 !Open = 5\nhere: !Close = 6\n\
If !A Then !B = 1 Else !C = 2\nSelect Case !A\nCase 1: !B = 1\nCase Else: !B = 2\nEnd Select\n\
!\u{c9}lan = 7: items!\u{c9}lan = !\u{c9}lan\nDebug.Print !A; !B, !C\nStore !A, !B\n.Update\n\
End With\nDim x!\nx! = 1\nEnd Sub\n";
    for host in [Host::Windows, Host::Linux] {
        let report = check_source("Main", source, host).unwrap();
        assert!(report.parse_errors.is_empty(), "{:?}", report.parse_errors);
        assert!(report.analysis_complete);
    }
}
