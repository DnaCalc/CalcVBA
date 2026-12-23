//! The COM call matrix (`calcvba-com-matrix`) in CalcVBA alone, on VM3 and the JIT.
use calcvba_com_matrix::{Outcome, Program, Report, Server, Verdict, cells, run_all};
use calcvba_hal::{HostPolicy, adapters::builder::HostBuilder, model::native_host_profile};
use calcvba_host::{Backend, Error, Module, ProcedureKind};
use calcvba_symbol::manifest as sym;

fn run(program: &Program, backend: Backend) -> Result<Vec<Outcome>, Outcome> {
    let module = |name: &str, kind, source: &str| sym::ModuleUnit {
        module_name: name.into(),
        module_kind: kind,
        attributes: sym::ModuleAttributes::named(name),
        source: source.into(),
    };
    let mut modules = vec![module("Api", sym::ModuleKind::Procedural, &program.source)];
    if let Some(class) = &program.class {
        modules.push(module("Sink", sym::ModuleKind::Class, class));
    }
    let (name, libid, major, minor) = program.server.library();
    let manifest = sym::SymbolProjectManifest {
        project_name: "Matrix".into(),
        project_kind: sym::ProjectKind::Source,
        modules,
        references: if program.early {
            vec![sym::ProjectReference::TypeLibrary {
                name: name.into(),
                guid: Some(libid.into()),
                version_major: Some(major),
                version_minor: Some(minor),
                lcid: None,
                import_lib: None,
            }]
        } else {
            vec![]
        },
        reference_projects: vec![],
        conditional_constants: Default::default(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    };
    let host = HostBuilder::new()
        .profile(native_host_profile())
        .policy(HostPolicy::native())
        .build();
    let session = Module::load_project(&manifest, &calcvba_symbol::CatalogTypeLibResolver)
        .and_then(|module| module.with_host(host).into_session(backend))
        .map_err(|error| match error {
            Error::Compile(why) => Outcome::CompileError(why),
            other => Outcome::Gap(other.to_string()),
        })?;
    Ok(program
        .functions
        .iter()
        .map(|(_, function)| {
            let go = session
                .bind("Api", function, ProcedureKind::Function)
                .unwrap();
            match session.call_bound(&go, &[], 1_000_000) {
                Ok(value) => Outcome::Answer(
                    value
                        .as_bstr()
                        .map_or_else(|| format!("{value:?}"), |text| text.as_str().to_string()),
                ),
                Err(error) => Outcome::Gap(error.to_string()),
            }
        })
        .collect())
}

fn matrix(server: Server) -> Report {
    let cells = cells(server);
    let vm3 = run_all(&cells, |program| run(program, Backend::Interpreter));
    let jit = run_all(&cells, |program| run(program, Backend::Jit));
    let mut report = Report::default();
    for ((cell, vm3), jit) in cells.iter().zip(vm3).zip(jit) {
        report.add(cell, &[("VM3".into(), vm3), ("JIT".into(), jit)]);
    }
    println!("{report}");
    report
}

fn all_agree(report: &Report) {
    for verdict in [Verdict::Wrong, Verdict::RunsDiffer, Verdict::Gap] {
        assert_eq!(report.count(verdict.clone()), 0, "{verdict:?}\n{report}");
    }
}

#[test]
#[cfg_attr(target_family = "wasm", ignore = "needs a thread")]
fn dictionary_calls_agree_with_vba_on_both_engines() {
    all_agree(&matrix(Server::Dictionary));
}

/// `tools/CalcVba.TestEventServer`: calls of every binding, and events.
#[cfg(windows)]
#[test]
#[ignore = "needs the registered CalcVba.TestEventServer"]
fn test_server_calls_agree_with_vba_on_both_engines() {
    all_agree(&matrix(Server::TestServer));
}
