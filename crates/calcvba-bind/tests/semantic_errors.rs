//! The error-tolerant binder: a project with several independent compile
//! errors reports every one of them with its module and span, and the first
//! is the error the ordinary compile reports, at the same place.

use calcvba_bind::{analyze_program, bind_program_located};
use calcvba_symbol::manifest::{
    ModuleAttributes, ModuleKind, ModuleUnit, ProjectKind, SymbolProjectManifest,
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

#[test]
fn a_symbol_model_error_is_reported_alone() {
    let model = analyze_program(
        &manifest(&[("Module1", "Sub Main()\r\n    x = (1 +\r\nEnd Sub\r\n")]),
        &NullTypeLibs,
        Mode::Native,
    );
    assert_eq!(model.errors.len(), 1, "{:?}", model.errors);
    let site = model.errors[0]
        .site
        .as_ref()
        .expect("a parse error has a site");
    assert_eq!(site.module, "Module1");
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
