//! Portability checking for the engine's public image and source APIs.

pub use calcvba_bind::portability::*;

#[cfg(test)]
mod tests {
    use calcvba_oxir::CalcImage;
    use calcvba_symbol::portability::Mode;

    use crate::{Engine, ExecBackend, HostConfig, RuntimeProfileId};

    #[test]
    fn prepare_image_session_bytes_enforces_portability_mode_before_linking() {
        let manifest = calcvba_symbol::manifest::SymbolProjectManifest {
            project_name: "ImageProbe".into(),
            project_kind: calcvba_symbol::manifest::ProjectKind::Source,
            modules: vec![calcvba_symbol::manifest::ModuleUnit {
                module_name: "Main".into(),
                module_kind: calcvba_symbol::manifest::ModuleKind::Procedural,
                attributes: calcvba_symbol::manifest::ModuleAttributes::named("Main"),
                source: "Private Declare PtrSafe Sub Absent Lib \"kernel32\" ()\n\
                         Public Sub Main()\n\
                         End Sub\n"
                    .into(),
            }],
            references: Vec::new(),
            reference_projects: Vec::new(),
            conditional_constants: Default::default(),
            conditional_compilation_target: Default::default(),
            codepage: None,
        };
        let core =
            calcvba_bind::bind_program(&manifest, &calcvba_symbol::CatalogTypeLibResolver).unwrap();
        let ox = calcvba_oxir::elaborate::elaborate(&core).unwrap();
        let bytes = CalcImage::new(vec![ox]).to_bytes().unwrap();

        let mut engine = Engine::new(HostConfig {
            backend: ExecBackend::Vm3,
        });
        engine.set_runtime_profile(RuntimeProfileId::LinuxStdio);
        engine.set_portability_mode(Mode::Strict);
        let err = match engine.prepare_image_session_bytes(&bytes) {
            Ok(_) => panic!("expected prepare_image_session_bytes rejection"),
            Err(err) => err,
        };
        let rendered = err.diagnostic().render_human();
        assert!(
            rendered.contains("PORT-E-UNSUPPORTED") && rendered.contains("kernel32!Absent"),
            "{rendered}"
        );
    }
}
