//! Opening an Office file's VBA project, and closing projects.

use crate::common;

use std::path::PathBuf;

use calcvba_language_service::{ModuleKind, Workspace, WorkspaceError};
use common::*;

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../calcvba-office/tests/fixtures")
        .join(name)
        .join("workbook.xlsm")
}

#[test]
fn an_office_file_opens_as_a_project_of_its_modules() {
    let mut ws = Workspace::new();
    let project = ws
        .load_office_file(&fixture("collection"))
        .expect("the workbook's VBA project opens");
    assert_eq!(ws.projects(), vec![project]);
    let modules = ws.modules(project);
    assert!(!modules.is_empty());
    for module in &modules {
        let text = ws.module_text(*module).unwrap();
        // The module stream's source, Attribute lines included, as the
        // compiler compiles it.
        assert!(text.starts_with("Attribute VB_Name = "), "{text}");
    }
    let _ = ws.diagnostics(project);
    let _ = ws.outline(modules[0]);

    // A second open of the same file is the project already open, and
    // changes nothing (cvr1 finding 5: a project is known by its file).
    let before = ws.snapshot();
    assert_eq!(ws.load_office_file(&fixture("collection")), Ok(project));
    assert_eq!(ws.snapshot(), before);
    assert_eq!(
        ws.project_origin(project),
        Some(fixture("collection").canonicalize().unwrap().as_path())
    );
    // Another project of that name, made in memory, is refused.
    let mut manifest = ws.compiler_manifest(project);
    manifest.reference_projects.clear();
    let error = ws.add_project(manifest).unwrap_err();
    assert!(
        matches!(error, WorkspaceError::DuplicateProject(_)),
        "{error:?}"
    );
    assert_eq!(ws.snapshot(), before);

    let error = ws
        .load_office_file(&fixture("no-such-fixture"))
        .unwrap_err();
    assert!(matches!(error, WorkspaceError::Load(_)), "{error:?}");
}

#[test]
fn saved_excel_solver_reference_exposes_its_object_browser_signatures() {
    use calcvba_office::{ModuleKind as OfficeKind, OfficeFile, Reference, ReferenceKind};

    let _offline = calcvba_com::ComPolicyScope::enter(|_, _| Err("offline test".into()));
    let mut office = OfficeFile::open(fixture("collection")).unwrap();
    office
        .project
        .modules
        .retain(|module| module.kind == OfficeKind::Document);
    office.project.references.push(Reference {
        name: "Solver".into(),
        kind: ReferenceKind::Project {
            absolute:
                r"*\CC:\Program Files\Microsoft Office\root\Office16\Library\SOLVER\SOLVER.XLAM"
                    .into(),
            relative: String::new(),
            major: 0,
            minor: 0,
        },
    });
    for (statement, expected) in [
        ("SolverReset 1, 2, 3", None),
        ("Solver.SolverReset 1", None),
        ("VBA_Functions.SolverReset", None),
        ("Solver.VBA_Functions.SolverReset", None),
        ("SolverLaden 1", None),
        (
            "Dim result As Variant\r\n    result = Solver.VBA_Functions.SolverGet(1)\r\n    Solver.VBA_Functions1.SolverLaden 1",
            None,
        ),
        (
            "Debug.Print Solver.VBA_Functions1.SolveurLire(noType:=1)",
            None,
        ),
        ("Debug.Print RatkaisinLisää(Soluviitt:=1, Suhde:=2)", None),
        ("ProblemløserTilbakestill", None),
        (
            "Dim control As Object, returnedVal As Variant\r\n    Solver.RibbonX_Callbacks.GetSolverScreentip control, returnedVal\r\n    Solver.RibbonX_Callbacks.GetSolverSupertip control, returnedVal",
            None,
        ),
        ("SolverAdd CellRef:=1, Relation:=1, FormulaText:=2", None),
        ("SolverSolve UserFinish:=True", None),
        ("Debug.Print SolverGet(1, \"a\")", None),
        (
            "SolverReset nm:=1",
            Some(("Named arguments not allowed", "nm:=")),
        ),
        (
            "SolverOk 1, 2, 3, 4, 5, 6, 7",
            Some((
                "Wrong number of arguments or invalid property assignment",
                "SolverOk",
            )),
        ),
        (
            "SolverOk SetCell:=1, NoSuch:=2",
            Some(("Named argument not found", "NoSuch:=")),
        ),
        ("SolverSave", Some(("Argument not optional", "SolverSave"))),
        ("SolverAdd 1", Some(("Argument not optional", "SolverAdd"))),
    ] {
        let source = format!(
            "Option Explicit\r\nPublic Sub ProbeSolver()\r\n    {statement}\r\nEnd Sub\r\n"
        );
        office
            .project
            .put_module("Probe", OfficeKind::Standard, &source)
            .unwrap();
        let mut ws = Workspace::new();
        let root = ws
            .load_read_office_file(&fixture("collection"), &office)
            .unwrap();
        let diagnostics = ws.compile_diagnostics(root);
        let actual: Vec<_> = diagnostics
            .iter()
            .map(|error| {
                (
                    error.diagnostic.message.as_str(),
                    text_of(&ws, error.module.unwrap(), error.range.unwrap()),
                )
            })
            .collect();
        let expected: Vec<_> = expected
            .into_iter()
            .map(|(message, token)| (message, token.to_string()))
            .collect();
        assert_eq!(actual, expected, "{statement}");
    }
}

#[test]
fn an_office_file_opens_its_saved_relative_vba_project_reference() {
    use calcvba_office::{ModuleKind as OfficeKind, OfficeFile, Reference, ReferenceKind};

    let files = std::env::temp_dir().join(format!("calcvba-ls-office-ref-{}", std::process::id()));
    std::fs::create_dir_all(files.join("Dependencies")).unwrap();
    let main_file = files.join("Main.xlsm");
    let lib_file = files.join("Dependencies/JuliaExcel.xlsm");
    let blank = || {
        let mut office = OfficeFile::open(fixture("collection")).unwrap();
        office
            .project
            .modules
            .retain(|module| module.kind == OfficeKind::Document);
        office.project.references.clear();
        office
    };
    let mut lib = blank();
    lib.project.properties.name = "JuliaExcel".into();
    lib.project
        .put_module(
            "Helpers",
            OfficeKind::Standard,
            "Public Sub JuliaLaunch()\r\nEnd Sub\r\n\
         Public Function JuliaTwice(ByVal n As Long) As Long\r\n    \
             JuliaTwice = n * 2\r\nEnd Function\r\n",
        )
        .unwrap();
    std::fs::write(&lib_file, lib.to_bytes().unwrap()).unwrap();

    let mut main = blank();
    main.project.properties.name = "MainProject".into();
    main.project.references.push(Reference {
        name: "JuliaExcel".into(),
        kind: ReferenceKind::Project {
            absolute: r"*\CC:\original\Dependencies\JuliaExcel.xlsm".into(),
            relative: r"*\C\Dependencies\JuliaExcel.xlsm".into(),
            major: lib.project.properties.version_major,
            minor: lib.project.properties.version_minor,
        },
    });
    main.project
        .put_module(
            "Probe",
            OfficeKind::Standard,
            "Option Explicit\r\nPublic Sub Main()\r\n    \
             JuliaLaunch\r\n    JuliaExcel.JuliaLaunch\r\n    JuliaExcel.Helpers.JuliaLaunch\r\n    \
             Debug.Print JuliaTwice(2)\r\nEnd Sub\r\n",
        )
        .unwrap();
    std::fs::write(&main_file, main.to_bytes().unwrap()).unwrap();

    let mut ws = Workspace::new();
    let loaded = ws.load_office_file(&main_file).unwrap();
    let linked = ws
        .project_by_name("JuliaExcel")
        .expect("saved relative reference opens");
    assert_eq!(
        ws.project_origin(linked),
        Some(lib_file.canonicalize().unwrap().as_path())
    );
    assert_eq!(ws.project_closure(loaded), [linked, loaded]);
    assert!(ws.compile_diagnostics(loaded).is_empty());

    std::fs::remove_file(lib_file).unwrap();
    let mut ws = Workspace::new();
    let loaded = ws.load_office_file(&main_file).unwrap();
    assert_eq!(ws.projects(), [loaded]);
    let errors = ws.compile_diagnostics(loaded);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(
        errors[0].diagnostic.message,
        "Can't find project or library"
    );
    assert_eq!(
        text_of(&ws, errors[0].module.unwrap(), errors[0].range.unwrap()),
        "JuliaLaunch"
    );

    main.project
        .put_module(
            "Probe",
            OfficeKind::Standard,
            "Public Sub Main()\r\nEnd Sub\r\n",
        )
        .unwrap();
    std::fs::write(&main_file, main.to_bytes().unwrap()).unwrap();
    let mut ws = Workspace::new();
    let loaded = ws.load_office_file(&main_file).unwrap();
    assert!(ws.compile_diagnostics(loaded).is_empty());
    std::fs::remove_dir_all(files).unwrap();
}

#[test]
fn a_closed_project_is_gone_and_its_referrers_lose_it() {
    let mut ws = Workspace::new();
    let lib = ws
        .add_project(project(
            "Lib",
            vec![module(
                "Helpers",
                ModuleKind::Procedural,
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
                ModuleKind::Procedural,
                "Option Explicit\r\nSub Run()\r\n    Debug.Print Twice(2)\r\nEnd Sub\r\n",
            )],
            &["Lib"],
        ))
        .unwrap();
    assert_eq!(ws.diagnostics(app), vec![]);
    let helpers = module_id(&ws, lib, "Helpers");
    let kept = ws.current_solution();

    ws.close_project(lib).unwrap();
    assert_eq!(ws.projects(), vec![app]);
    assert!(ws.project_by_name("Lib").is_none());
    assert!(ws.module_text(helpers).is_none());
    assert!(!ws.diagnostics(app).is_empty());
    assert_eq!(ws.close_project(lib), Err(WorkspaceError::UnknownProject));
    // An earlier snapshot still has it.
    assert_eq!(kept.projects().len(), 2);
    assert!(kept.module_text(helpers).is_some());

    // The name can be opened again, and the referrer binds to it.
    let reopened = ws
        .add_project(project(
            "Lib",
            vec![module(
                "Helpers",
                ModuleKind::Procedural,
                "Public Function Twice(ByVal x As Long) As Long\r\n    Twice = x * 2\r\nEnd Function\r\n",
            )],
            &[],
        ))
        .unwrap();
    assert_ne!(reopened, lib);
    assert_eq!(ws.diagnostics(app), vec![]);
}

/// cvr1 15:29 finding 8: the startup shim a run or a build adds to an executable project is
/// none of the user's modules; the project knows its startup procedure. A module may call the
/// project's `Main`, also in a run (the shim's own `Main` does not make the name ambiguous).
#[test]
fn an_executable_project_opens_as_its_own_modules_and_knows_where_it_starts() {
    let folder =
        std::env::temp_dir().join(format!("calcvba-ls-exe-project-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    for (name, text) in [
        (
            "App.bas",
            "Attribute VB_Name = \"App\"\r\nPublic Sub Main()\r\nEnd Sub\r\n",
        ),
        (
            "Other.bas",
            "Attribute VB_Name = \"Other\"\r\nPublic Sub Boot()\r\n    Main\r\nEnd Sub\r\n",
        ),
        (
            "Exe.basproj",
            "<Project><PropertyGroup><ProjectName>Exe</ProjectName><OutputType>Exe</OutputType></PropertyGroup></Project>",
        ),
        (
            "Boot.basproj",
            "<Project><PropertyGroup><ProjectName>Boot</ProjectName><OutputType>Exe</OutputType><EntryPoint>Other.Boot</EntryPoint></PropertyGroup></Project>",
        ),
    ] {
        std::fs::write(folder.join(name), text).unwrap();
    }
    for (file, entry) in [("Exe.basproj", "App.Main"), ("Boot.basproj", "Other.Boot")] {
        let mut ws = Workspace::new();
        let project = *ws
            .load_project_file(&folder.join(file))
            .unwrap()
            .last()
            .unwrap();
        let names: Vec<&str> = ws
            .modules(project)
            .into_iter()
            .filter_map(|module| ws.module_name(module))
            .collect();
        assert_eq!(names, ["App", "Other"], "{file}");
        assert_eq!(ws.project_entry_point(project), Some(entry), "{file}");
        let diagnostics = ws.diagnostics(project);
        assert!(diagnostics.is_empty(), "{file}: {diagnostics:?}");
    }
    std::fs::remove_dir_all(&folder).unwrap();
}

#[test]
fn a_saved_reference_whose_path_is_refused_does_not_bind_an_unrelated_open_project() {
    // cvr2 finding 7: the saved reference leaves the workbook's folder, so it stays
    // unresolved instead of binding another open project with the same name.
    use calcvba_office::{ModuleKind as OfficeKind, OfficeFile, Reference, ReferenceKind};

    let files = std::env::temp_dir().join(format!("calcvba-ls-refused-ref-{}", std::process::id()));
    std::fs::create_dir_all(files.join("Book")).unwrap();
    std::fs::create_dir_all(files.join("Unrelated")).unwrap();
    let main_file = files.join("Book/Main.xlsm");
    let unrelated_file = files.join("Unrelated/JuliaExcel.xlsm");
    let blank = || {
        let mut office = OfficeFile::open(fixture("collection")).unwrap();
        office
            .project
            .modules
            .retain(|module| module.kind == OfficeKind::Document);
        office.project.references.clear();
        office
    };
    let mut unrelated = blank();
    unrelated.project.properties.name = "JuliaExcel".into();
    unrelated
        .project
        .put_module(
            "Helpers",
            OfficeKind::Standard,
            "Public Sub JuliaLaunch()\r\nEnd Sub\r\n",
        )
        .unwrap();
    std::fs::write(&unrelated_file, unrelated.to_bytes().unwrap()).unwrap();

    let mut main = blank();
    main.project.properties.name = "MainProject".into();
    main.project.references.push(Reference {
        name: "JuliaExcel".into(),
        kind: ReferenceKind::Project {
            absolute: r"*\CC:\original\Elsewhere\JuliaExcel.xlsm".into(),
            relative: r"*\C..\Elsewhere\JuliaExcel.xlsm".into(),
            major: unrelated.project.properties.version_major,
            minor: unrelated.project.properties.version_minor,
        },
    });
    main.project
        .put_module(
            "Probe",
            OfficeKind::Standard,
            "Option Explicit\r\nPublic Sub Main()\r\n    JuliaLaunch\r\nEnd Sub\r\n",
        )
        .unwrap();
    std::fs::write(&main_file, main.to_bytes().unwrap()).unwrap();

    let mut ws = Workspace::new();
    let open = ws.load_office_file(&unrelated_file).unwrap();
    let loaded = ws.load_office_file(&main_file).unwrap();
    assert_eq!(ws.project_closure(loaded), [loaded]);
    let errors = ws.compile_diagnostics(loaded);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(
        errors[0].diagnostic.message,
        "Can't find project or library"
    );
    assert_eq!(ws.project_closure(open), [open]);
    std::fs::remove_dir_all(files).unwrap();
}
