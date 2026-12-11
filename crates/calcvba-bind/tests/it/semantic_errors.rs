//! The error-tolerant binder: a project with several independent compile
//! errors reports every one of them with its module and span, and the first
//! is the error the ordinary compile reports, at the same place.

use calcvba_bind::{analyze_program, bind_program_located};
use calcvba_symbol::manifest::{
    ModuleAttributes, ModuleKind, ModuleUnit, ProjectKind, ProjectReference, SymbolProjectManifest,
};
use calcvba_symbol::portability::Mode;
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

fn manifest(modules: &[(&str, &str)]) -> SymbolProjectManifest {
    SymbolProjectManifest {
        project_name: "VBAProject".into(),
        project_kind: ProjectKind::Source,
        modules: modules
            .iter()
            .map(|(name, source)| ModuleUnit {
                module_name: (*name).into(),
                module_kind: ModuleKind::Procedural,
                attributes: ModuleAttributes::named(*name),
                source: (*source).into(),
            })
            .collect(),
        references: Vec::new(),
        reference_projects: Vec::new(),
        conditional_constants: Default::default(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    }
}

/// Every error as (module, marked text, message).
fn errors(modules: &[(&str, &str)]) -> Vec<(String, String, String)> {
    let model = analyze_program(&manifest(modules), &NullTypeLibs, Mode::Native);
    model
        .errors
        .iter()
        .map(|located| {
            let site = located.site.as_ref().expect("every error has a site");
            let source = modules
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case(&site.module))
                .expect("the site names a module")
                .1;
            (
                site.module.clone(),
                source[site.span.start as usize..site.span.end as usize].to_string(),
                located.error.to_string(),
            )
        })
        .collect()
}

const MODULE1: &str = "Option Explicit\r\n\
Sub A()\r\n\
    x = 1\r\n\
    Dim y As Long\r\n\
    y = 2\r\n\
    Call Missing\r\n\
End Sub\r\n\
Sub B()\r\n\
    Dim i As Long\r\n\
    For i = 1 To 2\r\n\
        If i > 1 Then\r\n\
            z = i\r\n\
        End If\r\n\
    Next\r\n\
    GoTo Nowhere\r\n\
End Sub\r\n";

const MODULE2: &str = "Option Explicit\r\n\
Function F() As Long\r\n\
    Dim s As String\r\n\
    s = \"a\"\r\n\
    F = Len(s) + w\r\n\
End Function\r\n";

#[test]
fn every_independent_error_is_reported_with_its_place() {
    let found = errors(&[("Module1", MODULE1), ("Module2", MODULE2)]);
    let expected = [
        ("Module1", "x", "Variable not defined: x"),
        (
            "Module1",
            "Call Missing",
            "Sub or Function not defined: Missing",
        ),
        ("Module1", "z", "Variable not defined: z"),
        ("Module1", "Nowhere", "Label not defined"),
        ("Module2", "w", "Variable not defined: w"),
    ];
    let found: Vec<(&str, &str, &str)> = found
        .iter()
        .map(|(m, t, e)| (m.as_str(), t.as_str(), e.as_str()))
        .collect();
    assert_eq!(found, expected);
}

#[test]
fn the_first_error_is_the_compile_error_at_the_same_place() {
    for modules in [
        &[("Module1", MODULE1), ("Module2", MODULE2)][..],
        &[("Module2", MODULE2), ("Module1", MODULE1)][..],
        &[(
            "Module1",
            "Sub Main()\r\n    Dim i As Long\r\n    Exit For\r\n    i = 1\r\nEnd Sub\r\n",
        )][..],
    ] {
        let manifest = manifest(modules);
        let compile = bind_program_located(&manifest, &NullTypeLibs, Mode::Native)
            .expect_err("the project should not compile");
        let model = analyze_program(&manifest, &NullTypeLibs, Mode::Native);
        let first = model.errors.first().expect("the analysis reports an error");
        assert_eq!(first.error.to_string(), compile.error.to_string());
        assert_eq!(first.site, compile.site);
    }
}

#[test]
fn a_project_that_compiles_reports_no_errors() {
    let model = analyze_program(
        &manifest(&[(
            "Module1",
            "Option Explicit\r\nFunction Twice(n As Long) As Long\r\n    Twice = n * 2\r\nEnd Function\r\n",
        )]),
        &NullTypeLibs,
        Mode::Native,
    );
    assert!(model.errors.is_empty(), "{:?}", model.errors);
}

#[test]
fn an_undefined_label_is_marked_at_each_label_it_names() {
    let found = errors(&[(
        "Module1",
        "Sub Main()\r\n    On Error GoTo Handler\r\n    GoTo Done\r\n    Exit Sub\r\nEnd Sub\r\n",
    )]);
    let found: Vec<(&str, &str)> = found
        .iter()
        .map(|(_, t, e)| (t.as_str(), e.as_str()))
        .collect();
    assert_eq!(
        found,
        [
            ("Handler", "Label not defined"),
            ("Done", "Label not defined")
        ]
    );
}

const BROKEN1: &str = "Option Explicit\r\n\
Sub A()\r\n\
    x = (1 +\r\n\
End Sub\r\n\
Sub B()\r\n\
    y = 2\r\n\
End Sub\r\n";

const BROKEN2: &str = "Option Explicit\r\n\
Sub C()\r\n\
    Dim n As Long\r\n\
    n = (2 *\r\n\
    n = n + 1\r\n\
End Sub\r\n";

/// A module that does not parse still binds as far as its tree recovered:
/// each parse error is reported at its place, in module order, then the
/// other errors; a line that does not parse reports nothing else.
#[test]
fn syntax_errors_in_several_modules_are_each_reported_and_the_rest_binds() {
    let manifest = manifest(&[("Module1", BROKEN1), ("Module2", BROKEN2)]);
    let model = analyze_program(&manifest, &NullTypeLibs, Mode::Native);
    let found: Vec<(String, u32, String)> = model
        .errors
        .iter()
        .map(|located| {
            let site = located.site.as_ref().expect("every error has a site");
            (
                site.module.clone(),
                site.span.start,
                located.error.to_string(),
            )
        })
        .collect();
    let line_of = |source: &str, needle: &str| source.find(needle).unwrap() as u32;
    let parse_errors: Vec<(&str, u32)> = found
        .iter()
        .filter(|(_, _, e)| e.contains("syntax parse failed"))
        .map(|(m, at, _)| (m.as_str(), *at))
        .collect();
    assert!(
        parse_errors.len() >= 2,
        "a parse error in each module: {found:?}"
    );
    assert_eq!(parse_errors[0].0, "Module1");
    assert!(
        parse_errors[0].1 >= line_of(BROKEN1, "x = (1 +"),
        "{found:?}"
    );
    assert_eq!(parse_errors.last().unwrap().0, "Module2");
    let others: Vec<(&str, &str)> = found
        .iter()
        .filter(|(_, _, e)| !e.contains("syntax parse failed"))
        .map(|(m, _, e)| (m.as_str(), e.as_str()))
        .collect();
    assert_eq!(others, [("Module1", "Variable not defined: y")]);
    // The first is the compile's error, at the same place.
    let compile = bind_program_located(&manifest, &NullTypeLibs, Mode::Native)
        .expect_err("the project should not compile");
    assert_eq!(model.errors[0].error.to_string(), compile.error.to_string());
    assert_eq!(model.errors[0].site, compile.site);
    // Names in a module that does not parse still answer.
    let n = BROKEN2.find("n = n").unwrap() as u32;
    assert_eq!(
        model
            .symbol_at("VBAProject", "Module2", n)
            .map(|s| s.key.to_string())
            .as_deref(),
        Some("vbaproject.module2.c.n")
    );
}

const DUPLICATES: &str = "Option Explicit\r\n\
Sub A()\r\n\
    Dim x As Long\r\n\
    Dim x As String\r\n\
    q = 1\r\n\
End Sub\r\n\
Sub B()\r\n\
End Sub\r\n\
Sub B()\r\n\
End Sub\r\n";

/// A rejected declaration is reported at the declaration, and the analysis
/// goes on past it; the compile marks the same place.
#[test]
fn each_rejected_declaration_is_reported_with_its_place() {
    let found = errors(&[("Module1", DUPLICATES)]);
    let found: Vec<(&str, &str)> = found
        .iter()
        .map(|(_, t, e)| (t.as_str(), e.as_str()))
        .collect();
    assert_eq!(
        found,
        [
            (
                "x As String",
                "symbol model error: duplicate symbol `x` in Local namespace"
            ),
            (
                "B",
                "symbol model error: duplicate symbol `B` in Procedure namespace"
            ),
            ("q", "Variable not defined: q"),
        ]
    );
    let compile = bind_program_located(
        &manifest(&[("Module1", DUPLICATES)]),
        &NullTypeLibs,
        Mode::Native,
    )
    .expect_err("the module should not compile");
    let site = compile.site.expect("a declaration error has a site");
    assert_eq!(
        &DUPLICATES[site.span.start as usize..site.span.end as usize],
        "x As String"
    );
}

/// A declaration a later check rejects (a type name two modules declare)
/// is reported at the name; the analysis goes on past it.
#[test]
fn a_type_name_two_modules_declare_is_reported_where_it_is_used() {
    let shapes = "Public Type Shape\r\n    Sides As Long\r\nEnd Type\r\n";
    let main = "Option Explicit\r\nSub Main()\r\n    Dim s As Shape\r\n    q = 1\r\nEnd Sub\r\n";
    let modules = [("Shapes1", shapes), ("Shapes2", shapes), ("Main", main)];
    let found = errors(&modules);
    let found: Vec<(&str, &str, &str)> = found
        .iter()
        .map(|(m, t, e)| (m.as_str(), t.as_str(), e.as_str()))
        .collect();
    assert_eq!(
        found,
        [
            (
                "Main",
                "Shape",
                "symbol model error: ambiguous name detected: Shape"
            ),
            ("Main", "q", "Variable not defined: q"),
        ]
    );
    let compile = bind_program_located(&manifest(&modules), &NullTypeLibs, Mode::Native)
        .expect_err("the project should not compile");
    let site = compile.site.expect("a site");
    assert_eq!(site.module, "Main");
    assert_eq!(
        &main[site.span.start as usize..site.span.end as usize],
        "Shape"
    );
}

/// A directive that does not evaluate, a constant out of its type's range
/// and an Optional default that is no constant are each reported at their
/// place, in the compiler's order; the analysis goes on past them.
#[test]
fn directive_constant_and_default_errors_are_each_reported_with_their_place() {
    let source = "Option Explicit\r\n\
#If \"a\" Then\r\n\
#End If\r\n\
Const Big As Integer = 70000\r\n\
Sub S(Optional n As Long = Nowhere)\r\n\
End Sub\r\n\
Sub M()\r\n\
    q = 1\r\n\
End Sub\r\n";
    let found = errors(&[("Module1", source)]);
    let marked: Vec<&str> = found.iter().map(|(_, t, _)| t.as_str()).collect();
    assert_eq!(
        marked,
        ["#If \"a\" Then", "Big", "Nowhere", "q"],
        "{found:?}"
    );
    assert!(found[0].2.contains("conditional compilation"), "{found:?}");
    assert_eq!(found[3].2, "Variable not defined: q");
    let compile = bind_program_located(
        &manifest(&[("Module1", source)]),
        &NullTypeLibs,
        Mode::Native,
    )
    .expect_err("the module should not compile");
    assert_eq!(compile.error.to_string(), found[0].2);
    let site = compile.site.expect("a directive error has a site");
    assert_eq!(
        &source[site.span.start as usize..site.span.end as usize],
        "#If \"a\" Then"
    );
}

/// Over every conformance module: a module that compiles analyzes without
/// errors, and one that does not analyzes to the compile's error, at the same
/// place, first.
#[test]
fn the_analysis_agrees_with_the_compile_on_the_conformance_modules() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/tests");
    let mut paths: Vec<_> = std::fs::read_dir(&dir)
        .expect("conformance tests")
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "bas"))
        .collect();
    paths.sort();
    let (mut compiled, mut failed) = (0, 0);
    for path in &paths {
        let source = std::fs::read_to_string(path).expect("module text");
        let manifest = manifest(&[("Module1", source.as_str())]);
        let compile = bind_program_located(&manifest, &NullTypeLibs, Mode::Native);
        let model = analyze_program(&manifest, &NullTypeLibs, Mode::Native);
        match compile {
            Ok(_) => {
                compiled += 1;
                assert!(
                    model.errors.is_empty(),
                    "{}: {:?}",
                    path.display(),
                    model.errors
                );
            }
            Err(error) => {
                failed += 1;
                let first = model
                    .errors
                    .first()
                    .unwrap_or_else(|| panic!("{}: the analysis found no error", path.display()));
                assert_eq!(
                    (first.error.to_string(), &first.site),
                    (error.error.to_string(), &error.site),
                    "{}",
                    path.display()
                );
            }
        }
    }
    eprintln!("{compiled} conformance modules compiled, {failed} did not");
    assert!(compiled > 400, "{compiled} compiled, {failed} failed");
}

/// Every conformance module with its middle line cut in half (most then do
/// not parse): the analysis of the recovered tree finishes, and its first
/// error is the compile's, at the same place.
#[test]
fn a_broken_line_in_any_conformance_module_analyzes_to_the_compile_error_first() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/tests");
    let mut paths: Vec<_> = std::fs::read_dir(&dir)
        .expect("conformance tests")
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "bas"))
        .collect();
    paths.sort();
    let mut broken = 0;
    for path in &paths {
        let source = std::fs::read_to_string(path).expect("module text");
        let lines: Vec<&str> = source.split_inclusive('\n').collect();
        let middle = lines.len() / 2;
        let mut cut = String::new();
        for (index, line) in lines.iter().enumerate() {
            if index == middle {
                let text = line.trim_end();
                let mut half = text.len() / 2;
                while !text.is_char_boundary(half) {
                    half -= 1;
                }
                cut.push_str(&text[..half]);
                cut.push_str(&line[text.len()..]);
            } else {
                cut.push_str(line);
            }
        }
        let manifest = manifest(&[("Module1", cut.as_str())]);
        let compile = bind_program_located(&manifest, &NullTypeLibs, Mode::Native);
        let model = analyze_program(&manifest, &NullTypeLibs, Mode::Native);
        match compile {
            Ok(_) => assert!(
                model.errors.is_empty(),
                "{}: {:?}",
                path.display(),
                model.errors
            ),
            Err(error) => {
                broken += 1;
                let first = model
                    .errors
                    .first()
                    .unwrap_or_else(|| panic!("{}: the analysis found no error", path.display()));
                assert_eq!(
                    (first.error.to_string(), &first.site),
                    (error.error.to_string(), &error.site),
                    "{}",
                    path.display()
                );
            }
        }
    }
    assert!(broken > 200, "{broken} broken");
}

/// The compiler binds a module that creates a Scripting.Dictionary with its
/// text rewritten; errors are still marked in the module's own text.
#[test]
fn errors_after_a_rewritten_dictionary_are_marked_in_the_modules_own_text() {
    let source = "Option Explicit\r\n\
Sub Main()\r\n\
    Dim d As Object: Set d = CreateObject(\"Scripting.Dictionary\"): q = 1\r\n\
    w = 2\r\n\
End Sub\r\n";
    let found = errors(&[("Module1", source)]);
    let found: Vec<(&str, &str)> = found
        .iter()
        .map(|(_, t, e)| (t.as_str(), e.as_str()))
        .collect();
    assert_eq!(
        found,
        [
            ("q", "Variable not defined: q"),
            ("w", "Variable not defined: w")
        ]
    );
    let compile = bind_program_located(
        &manifest(&[("Module1", source)]),
        &NullTypeLibs,
        Mode::Native,
    )
    .expect_err("the module should not compile");
    let site = compile.site.expect("a site");
    assert_eq!(
        &source[site.span.start as usize..site.span.end as usize],
        "q"
    );
}

const FAILED_HEADERS: &str = "Option Explicit\r\n\
Sub S()\r\n\
    If c1 Then\r\n\
        b1 = 1\r\n\
    ElseIf c2 Then\r\n\
        b2 = 1\r\n\
    Else\r\n\
        b3 = 1\r\n\
    End If\r\n\
    If c3 Then b4 = 1\r\n\
    For i1 = 1 To n1 Step s1\r\n\
        b5 = 1\r\n\
    Next\r\n\
    For Each e1 In coll1\r\n\
        b6 = 1\r\n\
    Next\r\n\
    Do While c4\r\n\
        b7 = 1\r\n\
    Loop\r\n\
    While c5\r\n\
        b8 = 1\r\n\
    Wend\r\n\
    Select Case sel1\r\n\
        Case c6, 1 To c7\r\n\
            b9 = 1\r\n\
        Case Else\r\n\
            b10 = 1\r\n\
    End Select\r\n\
    With o1\r\n\
        b11 = .Name\r\n\
    End With\r\n\
End Sub\r\n";

/// A control statement whose header does not bind still has its body bound:
/// each undeclared name in a header and in the body it controls is reported,
/// in the order the compile binds them, and the first is the compile's error.
#[test]
fn the_body_of_a_control_statement_whose_header_fails_is_still_bound() {
    let found = errors(&[("Module1", FAILED_HEADERS)]);
    let found: Vec<&str> = found.iter().map(|(_, text, _)| text.as_str()).collect();
    assert_eq!(
        found,
        [
            "c1", "b1", "c2", "b2", "b3", "c3", "b4", "i1", "n1", "s1", "b5", "e1", "coll1", "b6",
            "b7", "c4", "c5", "b8", "sel1", "b9", "c6", "c7", "b10", "o1", "b11",
        ]
    );
    let manifest = manifest(&[("Module1", FAILED_HEADERS)]);
    let compile = bind_program_located(&manifest, &NullTypeLibs, Mode::Native)
        .expect_err("the project should not compile");
    let model = analyze_program(&manifest, &NullTypeLibs, Mode::Native);
    assert_eq!(model.errors[0].error.to_string(), compile.error.to_string());
    assert_eq!(model.errors[0].site, compile.site);
}

/// Excel 16.0.20625.20174 (vbe1, VBE Debug > Compile): a UserForm's `Me.total` does not
/// reach `Private total` ("Method or data member not found", `.total` selected); with
/// `Public total` the form compiles and `Me.total` is the form's own field.
#[test]
fn userform_code_binds_me_to_the_form_instance() {
    let private = "Option Explicit\r\n\
                   Private total As Long\r\n\
                   Public Function ReadTotal() As Long\r\n\
                       ReadTotal = Me.total\r\n\
                   End Function\r\n";
    let public = private.replace("Private total", "Public total");
    let form = |source: &str| {
        let mut manifest = manifest(&[("ProbePanel", source)]);
        manifest.project_kind = ProjectKind::Host;
        manifest.modules[0].module_kind = ModuleKind::Form;
        manifest.modules[0].attributes.vb_predeclared_id = true;
        manifest.references.push(ProjectReference::TypeLibrary {
            name: "FormsLibrary".into(),
            guid: None,
            version_major: None,
            version_minor: None,
            lcid: None,
            import_lib: None,
        });
        manifest
    };

    let manifest = form(private);
    let mode = Mode::for_project(&manifest);
    let model = analyze_program(&manifest, &NullTypeLibs, mode);
    assert_eq!(model.errors.len(), 1, "{:?}", model.errors);
    let error = &model.errors[0];
    assert_eq!(error.error.to_string(), "Method or data member not found");
    let site = error.site.as_ref().expect("the member's site");
    assert_eq!(
        &private[site.span.start as usize..site.span.end as usize],
        ".total"
    );
    let strict = bind_program_located(&manifest, &NullTypeLibs, mode).unwrap_err();
    assert_eq!(strict.site, error.site);

    let manifest = form(&public);
    let model = analyze_program(&manifest, &NullTypeLibs, mode);
    assert!(model.errors.is_empty(), "{:?}", model.errors);
    let at = public.find(".total").unwrap() as u32 + 1;
    let field = model.symbol_at("VBAProject", "ProbePanel", at).unwrap();
    assert_eq!(field.key.as_str(), "vbaproject.probepanel.total");

    let program = bind_program_located(&manifest, &NullTypeLibs, mode)
        .expect("internal UserForm code should bind");
    assert_eq!(program.classes[0].name, "ProbePanel");
    assert!(program.globals.is_empty());
}

#[test]
fn creating_a_userform_still_requires_a_forms_host() {
    let mut manifest = manifest(&[
        ("ProbePanel", "Option Explicit\r\n"),
        (
            "Module1",
            "Sub Run()\r\n    Dim panel As Object\r\n    Set panel = New ProbePanel\r\nEnd Sub\r\n",
        ),
    ]);
    manifest.modules[0].module_kind = ModuleKind::Form;

    let error = bind_program_located(&manifest, &NullTypeLibs, Mode::Native)
        .expect_err("creating a form requires the forms host");
    assert!(matches!(
        error.error,
        calcvba_bind::BindError::Unsupported(_)
    ));
}

#[test]
fn syntax_recovery_keeps_an_unrelated_unsupported_construct_in_the_same_module() {
    let source = "Option Explicit\r\n\
                  Sub Broken()\r\n\
                      Dim value As Long\r\n\
                      value = (1 + 2\r\n\
                  End Sub\r\n\
                  Sub OpenPanel()\r\n\
                      Dim panel As Object\r\n\
                      Set panel = New ProbePanel\r\n\
                  End Sub\r\n";
    let mut manifest = manifest(&[("ProbePanel", "Option Explicit\r\n"), ("Module1", source)]);
    manifest.modules[0].module_kind = ModuleKind::Form;

    let model = analyze_program(&manifest, &NullTypeLibs, Mode::Native);
    let codes: Vec<_> = model
        .errors
        .iter()
        .map(|error| error.to_diagnostic().code.to_string())
        .collect();
    assert_eq!(codes, ["SYN-E-PARSE", "BIND-E-UNSUPPORTED-CONSTRUCT"]);
    let site = model.errors[1].site.as_ref().unwrap();
    assert_eq!(site.module, "Module1");
    let marked = &source[site.span.start as usize..site.span.end as usize];
    assert!(marked.contains("New ProbePanel"), "{marked:?}");
}

#[test]
fn missing_withevents_source_types_are_located_and_do_not_stop_analysis() {
    let source = "Option Explicit\r\n\
                  Private WithEvents firstSource As Missing.Zed\r\n\
                  Private WithEvents secondSource As Missing.Able\r\n\
                  Public Function ReadTotal() As Long\r\n\
                      Dim total As Long\r\n\
                      total = 5\r\n\
                      ReadTotal = total\r\n\
                  End Function\r\n";
    let mut manifest = manifest(&[("EventSink", source)]);
    manifest.modules[0].module_kind = ModuleKind::Class;

    let model = analyze_program(&manifest, &NullTypeLibs, Mode::Native);
    assert_eq!(model.errors.len(), 2, "{:?}", model.errors);
    // Excel 16.0.20625.20174 (vbe1, VBE Debug > Compile): "User-defined type not
    // defined" with `WithEvents name As Type` selected.
    let expected = [
        ("WithEvents firstSource As Missing.Zed", "Missing.Zed"),
        ("WithEvents secondSource As Missing.Able", "Missing.Able"),
    ];
    for (error, (declarator, source_type)) in model.errors.iter().zip(expected) {
        let site = error.site.as_ref().expect("WithEvents declaration site");
        assert_eq!(site.module, "EventSink");
        assert_eq!(
            &source[site.span.start as usize..site.span.end as usize],
            declarator
        );
        assert!(
            matches!(&error.error, calcvba_bind::BindError::UserDefinedTypeNotDefined { name } if name == source_type),
            "{:?}",
            error.error
        );
        assert_eq!(error.error.to_string(), "User-defined type not defined");
    }

    let strict = bind_program_located(&manifest, &NullTypeLibs, Mode::Native).unwrap_err();
    assert_eq!(strict.to_diagnostic(), model.errors[0].to_diagnostic());
    assert_eq!(strict.site, model.errors[0].site);
    let usage = source.rfind("total").unwrap() as u32;
    assert_eq!(
        model
            .symbol_at("VBAProject", "EventSink", usage)
            .unwrap()
            .key
            .as_str(),
        "vbaproject.eventsink.readtotal.total"
    );
}

/// dc-jdsp6: `Global` at module level of a standard module declares public
/// variables and constants ([MS-VBAL] 5.2.3.1, 5.2.3.2): another module of
/// the project uses them under Option Explicit, as it does a `Public` one and
/// not a `Private` one.
#[test]
fn global_declarations_are_public() {
    let declared = "Global CAMPO(1 To 82) As Object\r\nGlobal USUARIO As String\r\nGlobal Const LIMITE = 3\r\nPrivate oculto As Long\r\n";
    let user = "Option Explicit\r\nSub T()\r\n    USUARIO = \"x\"\r\n    Set CAMPO(LIMITE) = Nothing\r\n    oculto = 1\r\nEnd Sub\r\n";
    let found = errors(&[("Globals", declared), ("Uses", user)]);
    let found: Vec<(&str, &str, &str)> = found
        .iter()
        .map(|(m, t, e)| (m.as_str(), t.as_str(), e.as_str()))
        .collect();
    assert_eq!(found, [("Uses", "oculto", "Variable not defined: oculto")]);
}

/// dc-64fro: in a standard module `Global` may lead a Type, an Enum, a Sub, a Function and a
/// Declare as well as a variable or constant. Excel's VBE (vbe2, 16.0.20625, jzl2 step 2)
/// compiles the module and another module using the names under Option Explicit. (The
/// Declare is called in its own module: a Declare called from another module does not bind
/// here with or without `Global`.)
#[test]
fn global_types_enums_and_procedures_are_the_projects() {
    let declared = "Global g1 As Long\r\nGlobal Const G2 = 2\r\nGlobal Type GT\r\n    a As Long\r\nEnd Type\r\nGlobal Enum GE\r\n    ge1\r\nEnd Enum\r\nGlobal Sub GS()\r\nEnd Sub\r\nGlobal Function GF() As Long\r\nEnd Function\r\nGlobal Declare PtrSafe Function GetTickCount Lib \"kernel32\" () As Long\r\nSub Ticks()\r\n    Debug.Print GetTickCount()\r\nEnd Sub\r\n";
    let user = "Option Explicit\r\nSub U()\r\n    Dim x As GT\r\n    x.a = ge1\r\n    GS\r\n    Debug.Print GF(), g1, G2, x.a\r\nEnd Sub\r\n";
    let found = errors(&[("Module1", declared), ("Module2", user)]);
    assert!(found.is_empty(), "{found:?}");
}

/// dc-64fro: a class module has no `Global` declaration ([MS-VBAL] has none in a class
/// module). Excel's VBE (vbe2, 16.0.20625, jzl2 step 2) refuses `Global c1 As Long` and
/// `Global Const C2 = 1` there with this compile error, the `Global` token selected.
#[test]
fn global_in_a_class_module_is_a_compile_error() {
    for line in ["Global c1 As Long", "Global Const C2 = 1"] {
        let source = format!("{line}\r\nPublic Sub M()\r\nEnd Sub\r\n");
        let mut manifest = manifest(&[("Class1", source.as_str())]);
        manifest.modules[0].module_kind = ModuleKind::Class;
        let model = analyze_program(&manifest, &NullTypeLibs, Mode::Native);
        assert_eq!(model.errors.len(), 1, "{line}: {:?}", model.errors);
        let error = &model.errors[0];
        assert!(
            matches!(
                &error.error,
                calcvba_bind::BindError::Symbol(
                    calcvba_symbol::SymbolModelError::GlobalNotValidInObjectModule
                )
            ),
            "{line}: {:?}",
            error.error
        );
        assert_eq!(
            error.to_diagnostic().message,
            "Constants, fixed-length strings, arrays, user-defined types and Declare statements not allowed as Public members of object modules",
            "{line}"
        );
        let site = error.site.as_ref().expect("the declaration's site");
        assert_eq!(site.module, "Class1");
        assert!(
            source[site.span.start as usize..site.span.end as usize].starts_with("Global"),
            "{line}"
        );
    }
}

/// dc-nk6k4: the error-tolerant binder (the language service's) resolves a Public or `Global`
/// Declare from another module as the ordinary compile does, and reports a Private one there as
/// not defined there.
#[test]
fn a_public_declare_binds_from_another_module_and_a_private_one_does_not() {
    let declared = "Public Declare PtrSafe Function GetTickCount Lib \"kernel32\" () As Long\r\n\
Global Declare PtrSafe Sub Sleep Lib \"kernel32\" (ByVal ms As Long)\r\n\
Private Declare PtrSafe Function PrivTick Lib \"kernel32\" Alias \"GetTickCount\" () As Long\r\n";
    let user = "Option Explicit\r\nSub U()\r\n    Debug.Print GetTickCount(), Module1.GetTickCount()\r\n    Sleep 1\r\n    Module1.Sleep 1\r\nEnd Sub\r\n";
    assert_eq!(errors(&[("Module1", declared), ("Module2", user)]), []);
    let private = "Option Explicit\r\nSub U()\r\n    Debug.Print PrivTick()\r\nEnd Sub\r\n";
    let found = errors(&[("Module1", declared), ("Module2", private)]);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].0, "Module2");
    assert!(found[0].1.starts_with("PrivTick"), "{found:?}");
    assert_eq!(found[0].2, "Sub or Function not defined: PrivTick");
}

#[test]
fn call_statement_argument_errors_mark_the_measured_selection() {
    // mac1 case 60, Excel 16.0.20625: the VBE selects `Call NeedLong` for a wrong argument
    // count and for a missing argument, and the argument itself for a ByRef mismatch.
    for (statement, marked, message) in [
        (
            "Call NeedLong(wide, wide)",
            "Call NeedLong",
            "Wrong number of arguments or invalid property assignment",
        ),
        (
            "Call NeedLong(narrow)",
            "narrow",
            "ByRef argument type mismatch",
        ),
        ("Call NeedLong()", "Call NeedLong", "Argument not optional"),
    ] {
        let source = format!(
            "Option Explicit\r\nPrivate Sub NeedLong(ByRef n As Long)\r\nEnd Sub\r\n\
Public Sub BadEntry()\r\n    Dim wide As Long, narrow As Integer\r\n    {statement}\r\nEnd Sub\r\n"
        );
        let found = errors(&[("Main", &source)]);
        assert_eq!(found.len(), 1, "{statement}: {found:?}");
        assert_eq!(found[0].1, marked, "{statement}: {found:?}");
        assert!(found[0].2.starts_with(message), "{statement}: {found:?}");
    }
}

#[test]
fn a_duplicate_named_argument_marks_the_value_in_a_call_and_the_name_in_a_statement() {
    // smo1 W1 and smc7, Excel 16.0.20625: "Named argument already specified" selects the
    // second value in a function call and the procedure's name in a call statement.
    for (statement, marked) in [
        ("Debug.Print Left(\"abcdef\", Length:=2, Length:=3)", "3"),
        ("Debug.Print Mid(\"abcdef\", 2, Start:=3)", "3"),
        ("Debug.Print Twice(n:=1, n:=4)", "4"),
        ("T a:=1, a:=2", "T"),
    ] {
        let source = format!(
            "Sub T(a As Long)\r\nEnd Sub\r\nFunction Twice(n As Long) As Long\r\nEnd Function\r\n\
Sub Main()\r\n    {statement}\r\nEnd Sub\r\n"
        );
        let found = errors(&[("Main", &source)]);
        assert_eq!(found.len(), 1, "{statement}: {found:?}");
        assert_eq!(found[0].1, marked, "{statement}: {found:?}");
        assert!(
            found[0].2.starts_with("Named argument already specified"),
            "{statement}: {found:?}"
        );
    }
}
