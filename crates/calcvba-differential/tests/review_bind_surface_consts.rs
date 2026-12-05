//! dc-a7niy review row 13: constants and enum members of a compiled (bundle-only) referenced
//! project fold in the consumer's `Const` declarations and `Optional` defaults.

use std::collections::BTreeMap;

use calcvba_bundle::coreir::CoreConst;
use calcvba_differential::{Canon, Executor, run_ox_programs};
use calcvba_oxir::{CalcImage, CalcProgram};
use calcvba_symbol::CatalogTypeLibResolver;
use calcvba_symbol::manifest::{
    ModuleAttributes, ModuleKind, ModuleUnit, ProjectKind, ProjectReference, SymbolProjectManifest,
};
use calcvba_symbol::model::SymbolId;
use calcvba_symbol::surface::{
    ProjectExportSurface, SurfaceConst, synthesize_export_surface_from_core_program,
};

const LIB: &str = "Public Const K As Long = 5\nPublic Enum Color\n    Red = 7\nEnd Enum\nPublic Function Id(x As Long) As Long\n    Id = x\nEnd Function\n";
const MAIN: &str = "Public result As String\nConst M As Long = K + 1\nConst N As Long = Red + 1\nSub Main()\n    result = CStr(M) & \",\" & CStr(N) & \",\" & CStr(Id(1))\nEnd Sub\n";

fn module(name: &str, kind: ModuleKind, source: &str) -> ModuleUnit {
    let mut module = ModuleUnit {
        module_name: name.to_string(),
        module_kind: kind,
        attributes: ModuleAttributes::named(name),
        source: source.to_string(),
    };
    if kind == ModuleKind::Class {
        module.attributes.vb_exposed = true;
        module.attributes.vb_creatable = true;
    }
    module
}

fn manifest(
    name: &str,
    modules: Vec<ModuleUnit>,
    references: Vec<ProjectReference>,
) -> SymbolProjectManifest {
    SymbolProjectManifest {
        project_name: name.to_string(),
        project_kind: ProjectKind::Source,
        modules,
        references,
        reference_projects: Vec::new(),
        conditional_constants: BTreeMap::new(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    }
}

fn lib_reference() -> Vec<ProjectReference> {
    vec![ProjectReference::Project {
        referenced_project_name: "Lib".to_string(),
    }]
}

fn compiled_lib() -> (ProjectExportSurface, CalcProgram) {
    let lib = manifest(
        "Lib",
        vec![module("Tools", ModuleKind::Procedural, LIB)],
        Vec::new(),
    );
    let core = calcvba_bind::bind_program(&lib, &CatalogTypeLibResolver).expect("Lib binds");
    let mut surface = synthesize_export_surface_from_core_program(&core);
    // A compiled program carries no constants, so a loader publishes them in the surface.
    for (name, value, enum_name) in [
        ("K", CoreConst::I32(5), None),
        ("Red", CoreConst::I32(7), Some("Color".to_string())),
    ] {
        surface.consts.push(SurfaceConst {
            name: name.to_string(),
            symbol: SymbolId(0),
            value,
            enum_name,
        });
    }
    let ox = calcvba_oxir::elaborate::elaborate(&core).expect("Lib elaborates");
    let bytes = CalcImage::new(vec![ox])
        .to_bytes()
        .expect("image serializes");
    let mut image = CalcImage::from_bytes(&bytes).expect("image deserializes");
    (surface, image.programs.pop().expect("one program"))
}

fn run(executor: Executor) {
    let (surface, lib_program) = compiled_lib();
    let app = manifest(
        "App",
        vec![module("Main", ModuleKind::Procedural, MAIN)],
        lib_reference(),
    );
    let core = calcvba_bind::bind_program_with_project_surfaces(
        &app,
        &CatalogTypeLibResolver,
        std::slice::from_ref(&surface),
    )
    .expect("App binds against the Lib surface");
    let app_program = calcvba_oxir::elaborate::elaborate(&core).expect("App elaborates");
    let outcome = run_ox_programs(executor, &[lib_program, app_program]);
    let values = outcome
        .result
        .unwrap_or_else(|e| panic!("{executor:?} failed: {e}"));
    assert!(
        values
            .iter()
            .any(|v| matches!(v, Canon::Str(s) if s == "6,8,1")),
        "{executor:?} {values:?}"
    );
}

#[test]
fn compiled_reference_constants_fold_on_vm3() {
    run(Executor::Vm3);
}

#[test]
fn compiled_reference_constants_fold_on_the_jit() {
    run(Executor::Jit);
}
