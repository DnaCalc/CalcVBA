//! `Set`, `For Each` and `Property Let` with a value that is, or is not, an object, against the
//! answers of Excel 16.0.20625 (`conformance/excel-measurements/object-assignment`, 2026-12-22).

use calcvba_differential::Canon;
use calcvba_differential::parity::LinkedProject;
use calcvba_ir::FuncId;
use calcvba_symbol::CatalogTypeLibResolver;
use calcvba_symbol::manifest::{
    ModuleAttributes, ModuleKind, ModuleUnit, ProjectKind, ProjectReference, SymbolProjectManifest,
};

const PROBE: &str =
    include_str!("../../../../conformance/excel-measurements/object-assignment/SetProbe.bas");
const TARGET: &str =
    include_str!("../../../../conformance/excel-measurements/object-assignment/SetTarget.cls");
const EXCEL: &str =
    include_str!("../../../../conformance/excel-measurements/object-assignment/setprobe.excel.txt");

/// Rows both engines still answer differently: a late-bound `Set` of a value that is no object
/// (0 for 424), and a late-bound `Let`, which reads the object's default member first.
fn known_difference(row: &str) -> bool {
    (row.starts_with("latepropertyset") && row.ends_with("=424"))
        || row.starts_with("lateletrange=")
}

#[test]
fn both_engines_match_excel() {
    let class = TARGET.split_once("END\n").expect("a class header").1;
    let module = |name: &str, module_kind, source: &str| ModuleUnit {
        module_name: name.into(),
        module_kind,
        attributes: ModuleAttributes::named(name),
        source: source.into(),
    };
    let manifest = SymbolProjectManifest {
        project_name: "VBAProject".into(),
        project_kind: ProjectKind::Source,
        modules: vec![
            module("SetProbe", ModuleKind::Procedural, PROBE),
            module("SetTarget", ModuleKind::Class, class),
        ],
        references: vec![ProjectReference::TypeLibrary {
            name: "Excel".into(),
            guid: Some("{00020813-0000-0000-C000-000000000046}".into()),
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
    let programs: Vec<_> = calcvba_bind::bind_projects(&[manifest], &CatalogTypeLibResolver)
        .unwrap()
        .iter()
        .map(|program| calcvba_ir::elaborate::elaborate(program).unwrap())
        .collect();
    let run = programs[0]
        .funcs
        .iter()
        .position(|function| function.name.ends_with("RunSetProbe"))
        .unwrap();
    let comparison =
        LinkedProject::compile(&programs)
            .unwrap()
            .compare(FuncId(run), &[], 1_000_000);
    assert_eq!(comparison.differences(), Vec::<&str>::new());
    let answer = match comparison.vm3.outcome.result.as_deref() {
        Ok([Canon::StringBytes(bytes)]) => {
            let units: Vec<u16> = bytes
                .chunks(2)
                .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                .collect();
            String::from_utf16(&units).unwrap()
        }
        other => panic!("no answer: {other:?} {:?}", comparison.vm3.outcome.err),
    };
    let expected: Vec<&str> = EXCEL.lines().skip(1).collect();
    let rows: Vec<&str> = answer.lines().collect();
    assert_eq!(rows.len(), expected.len(), "{answer}");
    let wrong: Vec<_> = rows
        .iter()
        .zip(&expected)
        .filter(|(row, excel)| (row != excel) != known_difference(excel))
        .collect();
    assert_eq!(wrong, Vec::<(&&str, &&str)>::new());
}
