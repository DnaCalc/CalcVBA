//! Bind errors name where they were raised: the module and the span of the
//! innermost statement or expression the binder was binding.

use calcvba_bind::{BindError, bind_program_located};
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

/// The error, its module and the source text it marks.
fn site(modules: &[(&str, &str)]) -> (BindError, String, String) {
    let failure = bind_program_located(&manifest(modules), &NullTypeLibs, Mode::Native)
        .expect_err("the project should not bind");
    let site = failure.site.expect("the error should have a site");
    let source = modules
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(&site.module))
        .expect("the site names a module")
        .1;
    let text = source[site.span.start as usize..site.span.end as usize].to_string();
    (failure.error, site.module, text)
}

#[test]
fn an_undeclared_variable_marks_its_name() {
    let (error, module, text) = site(&[(
        "Module1",
        "Option Explicit\r\nSub Main()\r\n    Dim x As Long\r\n    x = total + 1\r\nEnd Sub\r\n",
    )]);
    assert!(
        matches!(error, BindError::VariableNotDefined { .. }),
        "{error}"
    );
    assert_eq!(module, "Module1");
    assert_eq!(text, "total");
}

#[test]
fn an_error_in_a_nested_block_marks_the_inner_statement() {
    let (error, _, text) = site(&[(
        "Module1",
        "Option Explicit\r\nSub Main()\r\n    Dim i As Long\r\n    For i = 1 To 3\r\n        If i > 1 Then\r\n            missing = i\r\n        End If\r\n    Next\r\nEnd Sub\r\n",
    )]);
    assert!(
        matches!(error, BindError::VariableNotDefined { .. }),
        "{error}"
    );
    assert_eq!(text, "missing");
}

#[test]
fn an_undefined_procedure_is_marked_in_its_own_module() {
    let (error, module, text) = site(&[
        (
            "Module1",
            "Sub Main()\r\n    Helper 1\r\nEnd Sub\r\nSub Helper(ByVal n As Long)\r\nEnd Sub\r\n",
        ),
        ("Module2", "Sub Other()\r\n    Frobnicate 2\r\nEnd Sub\r\n"),
    ]);
    assert!(
        matches!(error, BindError::SubOrFunctionNotDefined { .. }),
        "{error}"
    );
    assert_eq!(module, "Module2");
    assert!(text.contains("Frobnicate"), "{text}");
}

#[test]
fn a_located_error_keeps_the_compiler_message_and_adds_its_place() {
    let source = "Option Explicit\r\nSub Main()\r\n    total = 1\r\nEnd Sub\r\n";
    let failure = bind_program_located(
        &manifest(&[("Module1", source)]),
        &NullTypeLibs,
        Mode::Native,
    )
    .expect_err("the project should not bind");
    let plain = failure.error.to_diagnostic();
    let located = failure.to_diagnostic();
    assert_eq!(located.message, plain.message);
    assert_eq!(located.code, plain.code);
    let place = located.source.expect("a located diagnostic has a source");
    assert_eq!(place.module.as_deref(), Some("Module1"));
    let span = place.span.unwrap();
    assert_eq!(&source[span.start as usize..span.end as usize], "total");
}
