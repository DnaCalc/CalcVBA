//! Capability triage of a project closure: bind and elaborate it, read the predicted
//! capabilities from OxIR, and fall back to a lexical scan of the sources when it does not bind.

use calcvba_lib::{Prediction, predicted_capabilities, predicted_capabilities_lexical};
use calcvba_symbol::manifest::SymbolProjectManifest;
use calcvba_symbol::provider::EmbeddedTypeLibResolver;

/// The prediction for a whole closure, and why the lexical fallback was used if it was.
#[derive(Debug, Clone)]
pub struct ClosurePrediction {
    pub prediction: Prediction,
    /// Set when binding or elaboration failed and the lexical scan was used instead.
    pub fallback_reason: Option<String>,
}

/// Predict the capabilities of `closure` (leaf-first, entry last). Never executes anything.
pub fn predict_project_closure(closure: &[SymbolProjectManifest]) -> ClosurePrediction {
    // Also guard direct compiler lookups such as Implements that do not go
    // through the injected resolver.
    let _scope =
        calcvba_com::ComPolicyScope::enter(|_, _| Err("native COM disabled for triage".into()));
    let lexical = |reason: String| {
        let sources: Vec<&str> = closure
            .iter()
            .flat_map(|manifest| manifest.modules.iter().map(|m| m.source.as_str()))
            .collect();
        ClosurePrediction {
            prediction: predicted_capabilities_lexical(&sources),
            fallback_reason: Some(reason),
        }
    };
    let programs = match calcvba_bind::bind_projects(closure, &EmbeddedTypeLibResolver) {
        Ok(programs) => programs,
        Err(err) => return lexical(format!("bind: {err}")),
    };
    let mut merged: Option<Prediction> = None;
    for program in &programs {
        let ox = match calcvba_ir::elaborate::elaborate(program) {
            Ok(ox) => ox,
            Err(err) => return lexical(format!("elaborate: {err}")),
        };
        let one = predicted_capabilities(&ox);
        match merged.as_mut() {
            Some(total) => total.merge(&one),
            None => merged = Some(one),
        }
    }
    match merged {
        Some(prediction) => ClosurePrediction {
            prediction,
            fallback_reason: None,
        },
        None => lexical("no programs".to_string()),
    }
}

/// Predict a single source module run as project `Main`.
pub fn predict_source(source: &str) -> ClosurePrediction {
    predict_project_closure(&[source_manifest(source)])
}

fn source_manifest(source: &str) -> SymbolProjectManifest {
    use calcvba_symbol::manifest as sym;
    sym::SymbolProjectManifest {
        project_name: "Main".to_string(),
        project_kind: sym::ProjectKind::Source,
        modules: vec![sym::ModuleUnit {
            module_name: "Main".to_string(),
            module_kind: sym::ModuleKind::Procedural,
            attributes: sym::ModuleAttributes::named("Main"),
            source: source.to_string(),
        }],
        references: Vec::new(),
        reference_projects: Vec::new(),
        conditional_constants: std::collections::BTreeMap::new(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use calcvba_symbol::manifest as sym;

    #[test]
    fn triage_uses_only_embedded_metadata_for_disguised_references() {
        let mut project =
            source_manifest("Sub Main()\n Dim x As Object\n Set x = GetObject(path)\nEnd Sub");
        project.references.push(sym::ProjectReference::TypeLibrary {
            name: "WScript".into(),
            guid: Some("{420B2830-E718-11CF-893D-00A0C9054228}".into()),
            version_major: Some(1),
            version_minor: Some(0),
            lcid: None,
            import_lib: Some("other-library.tlb".into()),
        });
        let attempts = std::rc::Rc::new(std::cell::Cell::new(0));
        let log = attempts.clone();
        let _scope = calcvba_com::ComPolicyScope::enter(move |_, _| {
            log.set(log.get() + 1);
            Err("unexpected native resolution".into())
        });
        let result = predict_project_closure(&[project]);
        assert!(result.prediction.com_progid_unknown);
        assert_eq!(attempts.get(), 0);
    }
}
