//! Project metadata used by the Office adapter.

use crate::{Error, Module, ModuleKind, ProjectProperties, Reference, Result, invalid};
use calcvba_ovba::directory;

pub(crate) struct ParsedDirectory {
    pub properties: ProjectProperties,
    pub references: Vec<Reference>,
    pub modules: Vec<Module>,
    /// Each module's MBCS name, in modules order.
    pub ansi_names: Vec<String>,
}

pub(crate) fn read(bytes: &[u8], module_limit: usize) -> Result<ParsedDirectory> {
    let dir = directory::read(bytes, module_limit)?;
    let ansi_names = dir.modules.iter().map(|m| m.ansi_name.clone()).collect();
    Ok(ParsedDirectory {
        ansi_names,
        properties: dir.properties,
        references: dir
            .references
            .into_iter()
            .map(|reference| Reference {
                name: reference.name,
                kind: reference.kind,
            })
            .collect(),
        modules: dir
            .modules
            .into_iter()
            .map(|module| Module {
                name: module.name,
                stream_name: module.stream_name,
                kind: if module.procedural {
                    ModuleKind::Standard
                } else {
                    ModuleKind::Class
                },
                description: module.description,
                help_context: module.help_context,
                read_only: module.read_only,
                private: module.private,
                text_offset: module.text_offset,
                source: String::new(),
                document_version: None,
            })
            .collect(),
    })
}

// MS-OVBA 2.3.4.2.1.12 stores signed numeric project arguments, not the
// arbitrary constants allowed by source-level #Const statements.
fn project_constants(text: &str, cp: u16) -> Result<String> {
    let mut names = std::collections::BTreeSet::new();
    let mut result = Vec::new();
    for item in text.split(':').map(str::trim).filter(|s| !s.is_empty()) {
        let values = crate::parse_constants(item)
            .map_err(|_| invalid("project compilation arguments require numeric values"))?;
        let (name, value) = values
            .into_iter()
            .next()
            .ok_or_else(|| invalid("project compilation constant"))?;
        let mut chars = name.chars();
        if !chars.next().is_some_and(char::is_alphabetic)
            || !chars.all(|c| c.is_alphanumeric() || c == '_')
            || !names.insert(name.to_lowercase())
            || i16::try_from(value).is_err()
        {
            return Err(invalid(
                "project compilation arguments require unique VBA names and signed 16-bit integer values",
            ));
        }
        result.push(format!("{name} = {value}"));
    }
    let result = result.join(" : ");
    if crate::encode(&result, cp)?.len() > 1015 {
        return Err(Error::Limit("project compilation arguments"));
    }
    Ok(result)
}

pub(crate) fn write(
    properties: &ProjectProperties,
    references: &[Reference],
    modules: &[Module],
) -> Result<Vec<u8>> {
    let mut properties = properties.clone();
    properties.constants = project_constants(&properties.constants, properties.codepage)?;
    let references = references
        .iter()
        .map(|reference| directory::Reference {
            name: reference.name.clone(),
            kind: reference.kind.clone(),
        })
        .collect::<Vec<_>>();
    let modules = modules
        .iter()
        .map(|module| directory::Module {
            name: module.name.clone(),
            ansi_name: String::new(),
            stream_name: module.stream_name.clone(),
            procedural: module.kind == ModuleKind::Standard,
            description: module.description.clone(),
            help_context: module.help_context,
            read_only: module.read_only,
            private: module.private,
            // Source-only saves invalidate the cache and start directly with compressed source.
            text_offset: 0,
        })
        .collect::<Vec<_>>();
    Ok(directory::write(&properties, &references, &modules)?)
}
