//! Projects of one name open side by side: each keeps its own names.

use crate::common;

use std::path::{Path, PathBuf};

use calcvba_language_service::{
    Location, ModuleId, ModuleKind, ProjectId, Solution, Workspace, WorkspaceError,
};
use common::*;

const CODE: &str = "Option Explicit\r\n\
    Public Function Twice(ByVal x As Long) As Long\r\n    Twice = x * 2\r\nEnd Function\r\n\
    Public Sub Main()\r\n    Debug.Print Twice(1), Module1.Twice(2), VBAProject.Module1.Twice(3)\r\nEnd Sub\r\n";

fn same_named() -> (Workspace, ProjectId, ProjectId) {
    let mut ws = Workspace::new();
    ws.allow_same_project_names(true);
    let mut add = || {
        ws.add_project(project(
            "VBAProject",
            vec![module("Module1", ModuleKind::Procedural, CODE)],
            &[],
        ))
        .unwrap()
    };
    let (first, second) = (add(), add());
    (ws, first, second)
}

fn projects_of(ws: &Solution, places: &[Location]) -> Vec<ProjectId> {
    let mut out: Vec<_> = places
        .iter()
        .map(|l| ws.module_project(l.module).unwrap())
        .collect();
    out.dedup();
    out
}

/// A new folder with `files` (path, text) in it.
fn files(name: &str, files: &[(&str, String)]) -> PathBuf {
    let folder = std::env::temp_dir().join(format!("calcvba-ls-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    for (path, text) in files {
        let path = folder.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    folder
}

fn basproj(name: &str, module: &str, references: &[&str]) -> String {
    let references: String = references
        .iter()
        .map(|r| format!("<ProjectReference Include=\"{r}\"/>"))
        .collect();
    format!(
        "<Project><PropertyGroup><ProjectName>{name}</ProjectName>\
         <OutputType>Library</OutputType></PropertyGroup>\
         <ItemGroup>{references}<Module Include=\"{module}\"/></ItemGroup></Project>"
    )
}

fn helpers(factor: u32) -> String {
    format!(
        "Attribute VB_Name = \"Helpers\"\r\nOption Explicit\r\n\
         Public Function Scale(ByVal x As Long) As Long\r\n    Scale = x * {factor}\r\nEnd Function\r\n"
    )
}

fn caller() -> String {
    "Attribute VB_Name = \"Code\"\r\nOption Explicit\r\n\
     Public Sub Main()\r\n    Debug.Print Lib.Helpers.Scale(1)\r\nEnd Sub\r\n"
        .to_string()
}

fn open(ws: &mut Workspace, path: &Path) -> ProjectId {
    *ws.load_project_file(path).unwrap().last().unwrap()
}

fn at(ws: &Workspace, module: ModuleId, needle: &str) -> u32 {
    find(ws.module_text(module).unwrap(), needle, 0).start
}

#[test]
fn a_second_project_of_a_name_opens_only_when_allowed() {
    let mut ws = Workspace::new();
    let add = |ws: &mut Workspace| ws.add_project(project("VBAProject", vec![], &[]));
    let first = add(&mut ws).unwrap();
    assert_eq!(
        add(&mut ws),
        Err(WorkspaceError::DuplicateProject("VBAProject".into()))
    );
    ws.allow_same_project_names(true);
    let second = add(&mut ws).unwrap();
    assert_eq!(ws.projects_by_name("vbaproject"), [first, second]);
    assert_eq!(ws.project_by_name("VBAProject"), Some(first));
}

#[test]
fn definitions_and_references_stay_in_the_project_asked() {
    let (ws, first, second) = same_named();
    for project in [first, second] {
        assert_eq!(ws.diagnostics(project), vec![]);
        let module = module_id(&ws, project, "Module1");
        let offset = at(&ws, module, "Twice(1)");
        assert_eq!(ws.definition(module, offset).unwrap().module, module);
        let references = ws.references(module, offset, true);
        assert_eq!(references.len(), 5, "{references:?}");
        assert_eq!(projects_of(&ws, &references), [project]);

        let (_, symbol) = ws.symbol_at(module, offset).unwrap();
        assert_eq!(symbol.project, Some(project));
        assert_eq!(symbol.declaration.unwrap().module, module);
        assert_eq!(ws.symbol_references(&symbol, true), references);
        let by_id = ws.symbol_by_id_in(project, &symbol.id).unwrap();
        assert_eq!(by_id, symbol);
        let whole = ws.symbol_by_id_in(project, "project:VBAProject").unwrap();
        assert_eq!(whole.project, Some(project));
        assert_eq!(
            projects_of(&ws, &ws.symbol_references(&whole, true)),
            [project]
        );
    }
    let found: Vec<_> = ws
        .find_symbols("Twice")
        .into_iter()
        .map(|s| (s.id, s.project))
        .collect();
    let id = "function:vbaproject.module1.twice".to_string();
    assert_eq!(found, [(id.clone(), Some(first)), (id, Some(second))]);
}

#[test]
fn a_rename_leaves_the_other_project_as_it_is() {
    let (ws, first, second) = same_named();
    for (project, other) in [(first, second), (second, first)] {
        let module = module_id(&ws, project, "Module1");
        let edits = ws
            .rename(module, at(&ws, module, "Twice(1)"), "Double2")
            .unwrap();
        assert_eq!(edits.len(), 5, "{edits:?}");
        assert!(edits.iter().all(|e| e.module == module), "{edits:?}");
        let plan = ws
            .rename_symbol_in(project, "vbaproject.module1.twice", "Double2")
            .unwrap();
        assert_eq!(plan.edits, edits);
        let after = ws.with_edits(&edits);
        assert_eq!(
            after.module_text(module).unwrap(),
            CODE.replace("Twice", "Double2")
        );
        assert_eq!(
            after.module_text(module_id(&ws, other, "Module1")),
            Some(CODE)
        );
        assert_eq!(after.diagnostics(project), vec![]);
        assert_eq!(after.diagnostics(other), vec![]);
    }
}

// The name the other project of this name uses is free in this one, and the
// other way round.
#[test]
fn a_rename_conflicts_only_with_names_of_its_own_project() {
    let (mut ws, first, second) = same_named();
    let other = module_id(&ws, second, "Module1");
    let text = format!("{CODE}Public Sub Taken()\r\nEnd Sub\r\n");
    ws.set_module_text(other, &text, 1).unwrap();
    let module = module_id(&ws, first, "Module1");
    assert!(
        ws.rename(module, at(&ws, module, "Twice(1)"), "Taken")
            .is_ok()
    );
    assert!(
        ws.rename(other, at(&ws, other, "Twice(1)"), "Taken")
            .is_err()
    );
}

#[test]
fn closing_one_leaves_the_other() {
    let (mut ws, first, second) = same_named();
    ws.close_project(first).unwrap();
    assert_eq!(ws.project_by_name("VBAProject"), Some(second));
    let module = module_id(&ws, second, "Module1");
    let references = ws.references(module, at(&ws, module, "Twice(1)"), true);
    assert_eq!(references.len(), 5);
    assert_eq!(ws.diagnostics(second), vec![]);
}

#[test]
fn a_reference_with_a_file_binds_that_files_project() {
    let folder = files(
        "same-names-reference",
        &[
            ("One/Lib.basproj", basproj("Lib", "Helpers.bas", &[])),
            ("One/Helpers.bas", helpers(2)),
            ("Two/Lib.basproj", basproj("Lib", "Helpers.bas", &[])),
            ("Two/Helpers.bas", helpers(3)),
            (
                "App/App.basproj",
                basproj("App", "Code.bas", &["../Two/Lib.basproj"]),
            ),
            ("App/Code.bas", caller()),
        ],
    );
    let mut ws = Workspace::new();
    ws.allow_same_project_names(true);
    let one = open(&mut ws, &folder.join("One/Lib.basproj"));
    let app = open(&mut ws, &folder.join("App/App.basproj"));
    let two = open(&mut ws, &folder.join("Two/Lib.basproj"));
    assert_eq!(ws.projects(), [one, two, app]);
    assert_eq!(ws.project_closure(app), [two, app]);
    assert_eq!(ws.diagnostics(app), vec![]);

    let code = module_id(&ws, app, "Code");
    let call = at(&ws, code, "Scale(1)");
    let definition = ws.definition(code, call).unwrap();
    assert_eq!(definition.module, module_id(&ws, two, "Helpers"));
    let (_, symbol) = ws.symbol_at(code, call).unwrap();
    assert_eq!(symbol.project, Some(two));
    assert_eq!(ws.symbol_by_id_in(app, &symbol.id), Some(symbol));

    // From the project it references: the caller too. From the other: not.
    let uses = |project| {
        let module = module_id(&ws, project, "Helpers");
        projects_of(&ws, &ws.references(module, at(&ws, module, "Scale("), true))
    };
    assert_eq!(uses(two), [two, app]);
    assert_eq!(uses(one), [one]);

    let renamed = |project| {
        let module = module_id(&ws, project, "Helpers");
        let edits = ws
            .rename(module, at(&ws, module, "Scale("), "Grow")
            .unwrap();
        let after = ws.with_edits(&edits);
        assert_eq!(after.diagnostics(app), vec![]);
        [one, two].map(|p| {
            after
                .module_text(module_id(&ws, p, "Helpers"))
                .unwrap()
                .contains("Grow")
        })
    };
    assert_eq!(renamed(one), [true, false]);
    assert_eq!(renamed(two), [false, true]);

    // Its file's project closed, the reference does not take the other's.
    ws.close_project(two).unwrap();
    assert_eq!(ws.project_closure(app), [app]);
    assert!(!ws.diagnostics(app).is_empty());
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn a_project_and_its_references_must_have_different_names() {
    let folder = files(
        "same-names-closure",
        &[
            ("One/Lib.basproj", basproj("Lib", "Helpers.bas", &[])),
            ("One/Helpers.bas", helpers(2)),
            ("Two/Lib.basproj", basproj("Lib", "Helpers.bas", &[])),
            ("Two/Helpers.bas", helpers(3)),
            (
                "App/App.basproj",
                basproj(
                    "App",
                    "Code.bas",
                    &["../One/Lib.basproj", "../Two/Lib.basproj"],
                ),
            ),
            (
                "Mid/Lib.basproj",
                basproj("LIB", "Code.bas", &["../One/Lib.basproj"]),
            ),
            ("App/Code.bas", caller()),
            ("Mid/Code.bas", caller()),
        ],
    );
    let mut ws = Workspace::new();
    ws.allow_same_project_names(true);
    for file in ["App/App.basproj", "Mid/Lib.basproj"] {
        let before = ws.snapshot();
        let error = ws.load_project_file(&folder.join(file)).unwrap_err();
        assert!(
            matches!(error, WorkspaceError::SameNameInReferences { .. }),
            "{error:?}"
        );
        assert_eq!(ws.snapshot(), before);
    }
    let one = open(&mut ws, &folder.join("One/Lib.basproj"));
    let error = ws
        .with_references(
            one,
            vec![calcvba_language_service::NewReference::ProjectFile(
                folder.join("Two/Lib.basproj"),
            )],
        )
        .err()
        .unwrap();
    assert!(
        matches!(error, WorkspaceError::SameNameInReferences { .. }),
        "{error:?}"
    );
    std::fs::remove_dir_all(folder).unwrap();
}

/// A workbook whose project `name` has Module1 with `code`, and references the workbooks
/// `references` (project name, file name) beside it.
fn workbook(file: &Path, name: &str, code: &str, references: &[(&str, &str)]) {
    use calcvba_office::{ModuleKind as OfficeKind, OfficeFile, Reference, ReferenceKind};
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../calcvba-office/tests/fixtures/collection/workbook.xlsm");
    let mut office = OfficeFile::open(fixture).unwrap();
    office
        .project
        .modules
        .retain(|module| module.kind == OfficeKind::Document);
    office.project.references = references
        .iter()
        .map(|(name, file)| Reference {
            name: (*name).into(),
            kind: ReferenceKind::Project {
                absolute: format!(r"*\CC:\original\{file}"),
                relative: format!(r"*\C\{file}"),
                major: 1,
                minor: 0,
            },
        })
        .collect();
    office.project.properties.name = name.into();
    office
        .project
        .put_module("Module1", OfficeKind::Standard, code)
        .unwrap();
    std::fs::write(file, office.to_bytes().unwrap()).unwrap();
}

/// Workbooks A (VBAProject), which references B (Lib), which references C (VBAProject).
fn chained_workbooks(name: &str) -> (PathBuf, [PathBuf; 3]) {
    let folder = files(name, &[("made", String::new())]);
    let [a, b, c] = ["A.xlsm", "B.xlsm", "C.xlsm"].map(|file| folder.join(file));
    workbook(
        &a,
        "VBAProject",
        "Option Explicit\r\nPublic Sub Main()\r\n    Debug.Print Lib.Module1.Middle()\r\nEnd Sub\r\n",
        &[("Lib", "B.xlsm")],
    );
    workbook(
        &b,
        "Lib",
        "Option Explicit\r\nPublic Function Middle() As Long\r\n    Middle = Deepest()\r\nEnd Function\r\n",
        &[("VBAProject", "C.xlsm")],
    );
    workbook(
        &c,
        "VBAProject",
        "Option Explicit\r\nPublic Function Deepest() As Long\r\n    Deepest = 7\r\nEnd Function\r\n",
        &[],
    );
    (folder, [a, b, c])
}

#[test]
fn a_workbook_opens_whatever_the_open_ones_reference() {
    let (folder, [a, b, c]) = chained_workbooks("workbook-chain");
    for c_last in [true, false] {
        let mut ws = Workspace::new();
        ws.allow_same_project_names(true);
        let (first, lib, third);
        if c_last {
            first = ws.load_office_file(&a).unwrap();
            // C has A's name, so A's open leaves it out.
            lib = ws.project_by_name("Lib").unwrap();
            assert_eq!(ws.projects(), [first, lib]);
            third = ws.load_office_file(&c).unwrap();
        } else {
            lib = ws.load_office_file(&b).unwrap();
            third = ws.project_by_name("VBAProject").unwrap();
            first = ws.load_office_file(&a).unwrap();
        }
        assert_eq!(ws.projects().len(), 3);
        assert_eq!(ws.load_office_file(&b), Ok(lib));

        // B has its reference, and C's code is no part of A.
        assert_eq!(ws.project_closure(lib), [third, lib]);
        assert_eq!(ws.diagnostics(lib), vec![]);
        assert_eq!(ws.project_closure(first), [lib, first]);
        assert_eq!(ws.diagnostics(first), vec![]);
        let deepest = module_id(&ws, third, "Module1");
        let uses = ws.references(deepest, at(&ws, deepest, "Deepest()"), true);
        assert_eq!(projects_of(&ws, &uses), [lib, third]);

        // B compiled on its own has C.
        let own = ws.compiler_closure(lib);
        assert_eq!(own.len(), 2);
        assert_eq!(own[1].reference_projects[0].project_name, "VBAProject");

        // A rename in C changes B, and leaves A.
        let edits = ws
            .rename(deepest, at(&ws, deepest, "Deepest()"), "Bottom")
            .unwrap();
        let after = ws.with_edits(&edits);
        for (project, changed) in [(first, false), (lib, true), (third, true)] {
            let module = module_id(&ws, project, "Module1");
            let text = after.module_text(module).unwrap();
            assert_eq!(text != ws.module_text(module).unwrap(), changed, "{text}");
            assert_eq!(text.contains("Bottom"), changed, "{text}");
            assert_eq!(after.diagnostics(project), vec![]);
        }

        // A's run has B without what B references, and compiling for the run says so.
        let run = ws.compiler_closure(first);
        assert_eq!(run.len(), 2);
        assert!(run[0].reference_projects.is_empty());
        let errors = ws.closure_compile_diagnostics(first);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].module, Some(module_id(&ws, lib, "Module1")));
        assert_eq!(ws.closure_compile_diagnostics(lib), vec![]);

        // Other changes are not refused for what A sees.
        let other = ws.add_project(project("Other", vec![], &[])).unwrap();
        assert!(ws.with_references(other, vec![]).is_ok());
    }
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn a_reference_without_a_file_keeps_the_project_it_found() {
    let lib = |factor| {
        project(
            "Lib",
            vec![module("Helpers", ModuleKind::Procedural, &helpers(factor))],
            &[],
        )
    };
    let app = || {
        project(
            "App",
            vec![module("Code", ModuleKind::Procedural, &caller())],
            &["Lib"],
        )
    };
    let mut ws = Workspace::new();
    ws.allow_same_project_names(true);
    let first = ws.add_project(lib(2)).unwrap();
    let user = ws.add_project(app()).unwrap();
    let second = ws.add_project(lib(3)).unwrap();
    assert_eq!(ws.project_closure(user), [first, user]);
    assert_eq!(ws.diagnostics(user), vec![]);

    // The other closes and opens: nothing changes.
    ws.close_project(second).unwrap();
    let second = ws.add_project(lib(3)).unwrap();
    assert_eq!(ws.project_closure(user), [first, user]);

    // Its own closes: it does not take the other's, open all along. The next that opens it
    // does take, and keeps when the other closes.
    ws.close_project(first).unwrap();
    assert_eq!(ws.projects(), [user, second]);
    assert_eq!(ws.project_closure(user), [user]);
    assert!(!ws.diagnostics(user).is_empty());
    let again = ws.add_project(lib(2)).unwrap();
    assert_eq!(ws.projects(), [user, second, again]);
    assert_eq!(ws.project_closure(user), [again, user]);
    assert_eq!(ws.diagnostics(user), vec![]);
    ws.close_project(second).unwrap();
    assert_eq!(ws.project_closure(user), [again, user]);

    // Made beside two, it takes neither, until one is left.
    let mut ws = Workspace::new();
    ws.allow_same_project_names(true);
    let first = ws.add_project(lib(2)).unwrap();
    let second = ws.add_project(lib(3)).unwrap();
    let user = ws.add_project(app()).unwrap();
    assert_eq!(ws.project_closure(user), [user]);
    ws.close_project(first).unwrap();
    assert_eq!(ws.project_closure(user), [second, user]);
}
