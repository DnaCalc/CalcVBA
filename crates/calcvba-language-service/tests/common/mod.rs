#![allow(dead_code)]

use calcvba_language_service::{ModuleId, ModuleKind, ProjectId, TextRange, Workspace};
use calcvba_symbol::manifest::{
    ModuleAttributes, ModuleUnit, ProjectKind, ProjectReference, SymbolProjectManifest,
};

pub fn module(name: &str, kind: ModuleKind, source: &str) -> ModuleUnit {
    let mut attributes = ModuleAttributes::named(name);
    if kind == ModuleKind::Class {
        attributes.vb_exposed = false;
    }
    ModuleUnit {
        module_name: name.into(),
        module_kind: kind,
        attributes,
        source: source.into(),
    }
}

pub fn project(name: &str, modules: Vec<ModuleUnit>, references: &[&str]) -> SymbolProjectManifest {
    SymbolProjectManifest {
        project_name: name.into(),
        project_kind: ProjectKind::Source,
        modules,
        references: references
            .iter()
            .map(|r| ProjectReference::Project {
                referenced_project_name: (*r).into(),
            })
            .collect(),
        reference_projects: Vec::new(),
        conditional_constants: Default::default(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    }
}

/// A one-project workspace from `(module name, source)` pairs; standard modules.
pub fn workspace(modules: &[(&str, &str)]) -> (Workspace, ProjectId) {
    let mut ws = Workspace::new();
    let units = modules
        .iter()
        .map(|(name, source)| module(name, ModuleKind::Procedural, source))
        .collect();
    let project = ws.add_project(project("VBAProject", units, &[])).unwrap();
    (ws, project)
}

pub fn module_id(ws: &Workspace, project: ProjectId, name: &str) -> ModuleId {
    ws.module_by_name(project, name).unwrap()
}

/// The byte range of the `n`th (0-based) occurrence of `needle` in `text`.
pub fn find(text: &str, needle: &str, n: usize) -> TextRange {
    let start = text.match_indices(needle).nth(n).expect("needle").0 as u32;
    TextRange::new(start, start + needle.len() as u32)
}

pub fn text_of(ws: &Workspace, module: ModuleId, range: TextRange) -> String {
    ws.module_text(module).unwrap()[range.start as usize..range.end as usize].to_string()
}
