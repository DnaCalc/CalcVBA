use crate::common;

use calcvba_language_service::Workspace;
use calcvba_symbol::CatalogTypeLibResolver;
use calcvba_symbol::manifest::ProjectReference;
use common::*;

/// The compiler's own first error for the workspace's current project input.
fn compiler_diagnostic(
    ws: &Workspace,
    project: calcvba_language_service::ProjectId,
) -> calcvba_diagnostics::Diagnostic {
    let manifest = ws.compiler_manifest(project);
    calcvba_bind::bind_program_located(
        &manifest,
        &CatalogTypeLibResolver,
        ws.portability_mode(project),
    )
    .expect_err("the compiler should reject the project")
    .to_diagnostic()
}

#[test]
fn a_clean_project_has_no_diagnostics() {
    let (ws, project) = workspace(&[(
        "Module1",
        "Option Explicit\r\nPublic Function Twice(ByVal x As Long) As Long\r\n    Twice = x * 2\r\nEnd Function\r\n",
    )]);
    assert_eq!(ws.diagnostics(project), vec![]);
}

#[test]
fn one_diagnostic_names_the_missing_library_without_hiding_an_unrelated_error() {
    let source = "Option Explicit\n\
                  Sub ReadVendor()\n    \
                      Debug.Print ExampleTools.First\n    \
                      Debug.Print ExampleTools.Second\n    \
                      Debug.Print Typo\n\
                  End Sub\n";
    let mut manifest = project(
        "VBAProject",
        vec![module(
            "Probe",
            calcvba_language_service::ModuleKind::Procedural,
            source,
        )],
        &[],
    );
    manifest.references.push(ProjectReference::TypeLibrary {
        name: "ExampleTools".into(),
        guid: Some("{44B429E9-E215-4D0A-890E-51AA4122528A}".into()),
        version_major: Some(1),
        version_minor: Some(0),
        lcid: None,
        import_lib: None,
    });
    let mut ws = Workspace::new();
    let project = ws.add_project(manifest).unwrap();
    let diagnostics = ws.diagnostics(project);
    assert_eq!(diagnostics.len(), 2, "{diagnostics:#?}");
    assert_eq!(
        diagnostics[0].diagnostic.code.as_str(),
        "BIND-E-TYPE-LIBRARY-UNAVAILABLE"
    );
    assert!(diagnostics[0].diagnostic.message.contains("ExampleTools"));
    assert_eq!(
        diagnostics[1].diagnostic.message,
        "Variable not defined: Typo"
    );
    assert_eq!(
        ws.compile_diagnostics(project),
        vec![diagnostics[0].clone()]
    );
}

#[test]
fn a_syntax_error_is_the_compiler_diagnostic_at_its_token() {
    let source = "Sub Main()\r\n    x = (1 + 2\r\nEnd Sub\r\n";
    let (ws, project) = workspace(&[("Module1", source)]);
    let module = module_id(&ws, project, "Module1");
    let diagnostics = ws.diagnostics(project);
    assert_eq!(diagnostics.len(), 1, "{diagnostics:#?}");
    let compiler = compiler_diagnostic(&ws, project);
    assert_eq!(diagnostics[0].diagnostic, compiler);
    assert_eq!(compiler.code.as_str(), "SYN-E-PARSE");
    assert_eq!(diagnostics[0].module, Some(module));
    let span = compiler.source.as_ref().and_then(|s| s.span).unwrap();
    let range = diagnostics[0].range.unwrap();
    assert!(range.start <= span.start && span.start <= range.end);
}

#[test]
fn syntax_errors_are_reported_in_every_module() {
    let (ws, project) = workspace(&[
        ("Module1", "Sub A()\r\n    If Then\r\nEnd Sub\r\n"),
        ("Module2", "Sub B()\r\n    x = (1 + 2\r\nEnd Sub\r\n"),
    ]);
    let diagnostics = ws.diagnostics(project);
    let modules: Vec<_> = diagnostics
        .iter()
        .map(|d| ws.module_name(d.module.unwrap()).unwrap().to_string())
        .collect();
    assert!(modules.contains(&"Module1".to_string()), "{diagnostics:#?}");
    assert!(modules.contains(&"Module2".to_string()), "{diagnostics:#?}");
    // The first is the compiler's own error, unchanged.
    assert_eq!(diagnostics[0].diagnostic, compiler_diagnostic(&ws, project));
}

#[test]
fn editor_reports_each_broken_line_in_one_module() {
    let source = "Option Explicit\r\n\
                  Sub First()\r\n    Debug.Print (1 + 2\r\nEnd Sub\r\n\
                  Sub Second()\r\n    Debug.Print (3 + 4\r\nEnd Sub\r\n\
                  Sub Third()\r\n    undeclared = 5\r\nEnd Sub\r\n";
    let (ws, project) = workspace(&[("Module1", source)]);
    let diagnostics = ws.diagnostics(project);
    let syntax: Vec<_> = diagnostics
        .iter()
        .filter(|d| d.diagnostic.code.as_str() == "SYN-E-PARSE")
        .collect();
    assert_eq!(syntax.len(), 2, "{diagnostics:#?}");
    assert!(syntax[0].range.unwrap().start < syntax[1].range.unwrap().start);
    assert_eq!(ws.compile_diagnostics(project), vec![syntax[0].clone()]);
    assert!(
        diagnostics
            .iter()
            .any(|d| d.diagnostic.code.as_str() == "BIND-E-VARIABLE-NOT-DEFINED")
    );
}

#[test]
fn a_compile_error_is_the_compiler_diagnostic() {
    let source = "Option Explicit\r\nSub Main()\r\n    total = 1\r\nEnd Sub\r\n";
    let (ws, project) = workspace(&[("Module1", source)]);
    let diagnostics = ws.diagnostics(project);
    assert_eq!(diagnostics.len(), 1, "{diagnostics:#?}");
    let compiler = compiler_diagnostic(&ws, project);
    assert_eq!(compiler.message, "Variable not defined: total");
    assert_eq!(diagnostics[0].diagnostic, compiler);
    let module = module_id(&ws, project, "Module1");
    assert_eq!(diagnostics[0].module, Some(module));
    assert_eq!(text_of(&ws, module, diagnostics[0].range.unwrap()), "total");
}

#[test]
fn a_compile_error_in_a_class_is_marked_in_that_class() {
    let mut ws = Workspace::new();
    let project = ws
        .add_project(project(
            "VBAProject",
            vec![
                module(
                    "Module1",
                    calcvba_language_service::ModuleKind::Procedural,
                    "Sub Main()\r\n    Dim c As New Counter\r\n    c.Bump\r\nEnd Sub\r\n",
                ),
                module(
                    "Counter",
                    calcvba_language_service::ModuleKind::Class,
                    "Option Explicit\r\nPrivate n As Long\r\nPublic Sub Bump()\r\n    n = n + stepSize\r\nEnd Sub\r\n",
                ),
            ],
            &[],
        ))
        .unwrap();
    let diagnostics = ws.diagnostics(project);
    assert_eq!(diagnostics.len(), 1, "{diagnostics:#?}");
    let counter = module_id(&ws, project, "Counter");
    assert_eq!(diagnostics[0].module, Some(counter));
    assert_eq!(
        text_of(&ws, counter, diagnostics[0].range.unwrap()),
        "stepSize"
    );
    assert_eq!(diagnostics[0].diagnostic, compiler_diagnostic(&ws, project));
}

#[test]
fn an_edit_replaces_the_diagnostics() {
    let (mut ws, project) = workspace(&[(
        "Module1",
        "Option Explicit\r\nSub Main()\r\n    total = 1\r\nEnd Sub\r\n",
    )]);
    let module = module_id(&ws, project, "Module1");
    assert_eq!(ws.diagnostics(project).len(), 1);
    ws.set_module_text(
        module,
        "Option Explicit\r\nSub Main()\r\n    Dim total As Long\r\n    total = 1\r\nEnd Sub\r\n",
        2,
    )
    .unwrap();
    assert_eq!(ws.diagnostics(project), vec![]);
    assert_eq!(ws.module_version(module), Some(2));
    let insert = find(ws.module_text(module).unwrap(), "total = 1", 0);
    ws.edit_module_text(module, insert, "total = (1", 3)
        .unwrap();
    assert_eq!(ws.diagnostics(project).len(), 1);
}

#[test]
fn an_edit_in_a_referenced_project_reaches_its_referrer() {
    let mut ws = Workspace::new();
    let library = ws
        .add_project(project(
            "Lib",
            vec![module(
                "Helpers",
                calcvba_language_service::ModuleKind::Procedural,
                "Public Function Twice(ByVal x As Long) As Long\r\n    Twice = x * 2\r\nEnd Function\r\n",
            )],
            &[],
        ))
        .unwrap();
    let app = ws
        .add_project(project(
            "App",
            vec![module(
                "Main",
                calcvba_language_service::ModuleKind::Procedural,
                "Option Explicit\r\nSub Run()\r\n    Debug.Print Twice(2)\r\nEnd Sub\r\n",
            )],
            &["Lib"],
        ))
        .unwrap();
    assert_eq!(ws.diagnostics(app), vec![]);
    let helpers = module_id(&ws, library, "Helpers");
    ws.set_module_text(
        helpers,
        "Public Function Thrice(ByVal x As Long) As Long\r\n    Thrice = x * 3\r\nEnd Function\r\n",
        1,
    )
    .unwrap();
    let diagnostics = ws.diagnostics(app);
    assert_eq!(diagnostics.len(), 1, "{diagnostics:#?}");
    assert_eq!(diagnostics[0].diagnostic, compiler_diagnostic(&ws, app));
    assert_eq!(ws.diagnostics(library), vec![]);
}

// cvr1 finding 13: the editor saw only the compiler's first error.
#[test]
fn every_compile_error_is_reported_the_first_as_the_compiler_gives_it() {
    let (ws, project) = workspace(&[
        (
            "Module1",
            "Option Explicit\r\nSub A()\r\n    alpha = 1\r\nEnd Sub\r\nSub B()\r\n    beta = 2\r\nEnd Sub\r\n",
        ),
        (
            "Module2",
            "Option Explicit\r\nSub C()\r\n    gamma = 3\r\nEnd Sub\r\n",
        ),
    ]);
    let diagnostics = ws.diagnostics(project);
    let marked: Vec<_> = diagnostics
        .iter()
        .map(|d| {
            let module = d.module.unwrap();
            (
                ws.module_name(module).unwrap().to_string(),
                text_of(&ws, module, d.range.unwrap()),
                d.diagnostic.message.clone(),
            )
        })
        .collect();
    assert_eq!(
        marked,
        [
            ("Module1", "alpha", "Variable not defined: alpha"),
            ("Module1", "beta", "Variable not defined: beta"),
            ("Module2", "gamma", "Variable not defined: gamma"),
        ]
        .map(|(m, t, e)| (m.to_string(), t.to_string(), e.to_string()))
    );
    assert_eq!(diagnostics[0].diagnostic, compiler_diagnostic(&ws, project));
}

/// The error-tolerant analysis blanks a line that does not parse and binds
/// the rest, whichever line breaks the module uses (CR, LF, CRLF): in a
/// CR-only module it blanked every line (cvr1 12:19 finding 10's family).
#[test]
fn a_syntax_error_does_not_hide_the_rest_of_its_module_at_any_line_break() {
    for eol in ["\r\n", "\n", "\r"] {
        let source = [
            "Option Explicit",
            "Sub A()",
            "    x = (1 + 2",
            "End Sub",
            "Sub B()",
            "    total = 1",
            "End Sub",
            "",
        ]
        .join(eol);
        let (ws, project) = workspace(&[("Module1", &source)]);
        let messages: Vec<_> = ws
            .diagnostics(project)
            .into_iter()
            .map(|d| d.diagnostic.message)
            .collect();
        assert!(
            messages.iter().any(|m| m == "Variable not defined: total"),
            "{eol:?}: {messages:?}"
        );
    }
}

/// Each further line that does not parse is reported once, at its own line,
/// at CRLF, LF and CR alike: a CR-only module counted every error on its
/// first line and reported only one (cvr1 12:19 finding 10's family).
#[test]
fn each_line_that_does_not_parse_is_reported_at_any_line_break() {
    for eol in ["\r\n", "\n", "\r"] {
        let source = [
            "Sub A()",
            "    x = (1 + 2",
            "End Sub",
            "Sub B()",
            "    y = (3 + 4",
            "End Sub",
            "",
        ]
        .join(eol);
        let (ws, project) = workspace(&[("Module1", &source)]);
        let index = ws.line_index(module_id(&ws, project, "Module1")).unwrap();
        let lines: Vec<_> = ws
            .diagnostics(project)
            .into_iter()
            .map(|d| index.position(d.range.unwrap().start).line)
            .collect();
        assert_eq!(lines, [1, 4], "{eol:?}");
    }
}

#[test]
fn a_syntax_error_does_not_hide_compile_errors_elsewhere() {
    let (ws, project) = workspace(&[
        ("Module1", "Sub A()\r\n    x = (1 + 2\r\nEnd Sub\r\n"),
        (
            "Module2",
            "Option Explicit\r\nSub B()\r\n    total = 1\r\nEnd Sub\r\n",
        ),
    ]);
    let diagnostics = ws.diagnostics(project);
    assert_eq!(diagnostics.len(), 2, "{diagnostics:#?}");
    // The compiler's own error first: Module1 does not parse.
    assert_eq!(diagnostics[0].diagnostic, compiler_diagnostic(&ws, project));
    let module2 = module_id(&ws, project, "Module2");
    assert_eq!(diagnostics[1].module, Some(module2));
    assert_eq!(
        diagnostics[1].diagnostic.message,
        "Variable not defined: total"
    );
    assert_eq!(
        text_of(&ws, module2, diagnostics[1].range.unwrap()),
        "total"
    );
}

const BANG_MEMBERS: &str = "Sub Note(ByVal one As Variant, Optional ByVal two As Variant)\r\nEnd Sub\r\n\
Sub Store(rs As Object, items As Object)\r\nDim x!\r\nx! = 1\r\n\
With rs\r\n.AddNew\r\n!Date = Now\r\n!Code = !Other + 1\r\nx = !Code\r\nSet !Field = items\r\n\
!Code.Value = 1\r\n![Two Words] = 2\r\n!A!B = 3: !Name = 4\r\n10 !Open = 5\r\nhere: !Close = 6\r\n\
If !A Then !B = 1 Else !C = 2\r\nSelect Case !A\r\nCase 1: !B = 1\r\nCase Else: !B = 2\r\nEnd Select\r\n\
!\u{c9}lan = 7: items!\u{c9}lan = !\u{c9}lan\r\nDebug.Print !A; !B, !C\r\nNote !A, !B\r\n\
Open !Path For Input As #1\r\nPrint #1, !A\r\nClose #1\r\n.Update\r\nEnd With\r\nEnd Sub\r\n";

/// `!name` in a With block reads as the compiler reads it, and the pretty listing leaves it as it
/// stands: `Note !A` is a call with an argument, `Note!A` a member of `Note` (dc-z07hc).
#[test]
fn a_bang_member_in_a_with_block_is_clean_and_listed_as_written() {
    let (mut ws, project) = workspace(&[("Module1", BANG_MEMBERS)]);
    assert_eq!(ws.diagnostics(project), vec![]);
    let module = ws.modules(project)[0];
    let all = calcvba_language_service::TextRange::new(0, BANG_MEMBERS.len() as u32);
    let base = ws.snapshot();
    let (next, _) = ws.with_pretty_listing(module, &[all]);
    ws.try_apply(base, next).unwrap();
    assert_eq!(ws.module_text(module).unwrap(), BANG_MEMBERS);
}
