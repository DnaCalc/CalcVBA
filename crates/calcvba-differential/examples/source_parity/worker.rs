//! Run one project on both engines: `source_parity worker <input> [first run] [few]`.
//!
//! Prints one JSON object a line. A `begin` line comes before each engine starts, so the survey
//! knows what was running if this process ends.

use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::Path;

use calcvba_bind::LocatedBindError;
use calcvba_bundle::coreir::CoreProgram;
use calcvba_diagnostics::Diagnostic;
use calcvba_differential::parity::{Comparison, LinkedProject, Observation};
use calcvba_differential::{Canon, Executor};
use calcvba_ir::{CalcProgram, FuncId};
use calcvba_symbol::CatalogTypeLibResolver;
use calcvba_symbol::manifest::{
    ModuleAttributes, ModuleKind, ModuleUnit, ProjectKind, ProjectReference, SymbolProjectManifest,
};
use serde_json::{Value, json};

use crate::drivers::{self, Driver};

const STEPS: u64 = 2_000_000;
/// For a run that took too long with the ordinary number.
const FEW_STEPS: u64 = 20_000;
const EXCEL_LIBID: &str = "{00020813-0000-0000-C000-000000000046}";

pub fn emit(row: &Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{row}");
    let _ = out.flush();
}

/// Text of a source file: UTF-8, or the bytes as Latin-1.
fn text(path: &Path) -> Result<String, String> {
    let bytes = fs::read(path).map_err(|err| err.to_string())?;
    Ok(String::from_utf8(bytes)
        .unwrap_or_else(|err| err.into_bytes().iter().map(|b| char::from(*b)).collect())
        .trim_start_matches('\u{feff}')
        .to_owned())
}

fn module(path: &Path) -> Result<ModuleUnit, String> {
    let source = text(path)?;
    let attribute = |name: &str| {
        source.lines().find_map(|line| {
            let (key, value) = line.trim().split_once('=')?;
            let key = key.trim().strip_prefix("Attribute ")?;
            key.eq_ignore_ascii_case(name)
                .then(|| value.trim().trim_matches('"').to_owned())
        })
    };
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("Main");
    let name = attribute("VB_Name").unwrap_or_else(|| {
        let plain = stem.starts_with(|c: char| c.is_alphabetic())
            && stem.chars().all(|c| c.is_alphanumeric() || c == '_');
        if plain { stem } else { "Main" }.to_owned()
    });
    let mut attributes = ModuleAttributes::named(&name);
    let is = |name: &str| attribute(name).is_some_and(|value| value.eq_ignore_ascii_case("true"));
    attributes.vb_predeclared_id = is("VB_PredeclaredId");
    attributes.vb_exposed = is("VB_Exposed");
    let class = path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("cls"));
    // A class file starts with `VERSION`, `BEGIN` ... `END`, which is no VBA.
    let mut lines: Vec<&str> = source.lines().collect();
    if lines
        .first()
        .is_some_and(|line| line.to_ascii_uppercase().starts_with("VERSION "))
        && let Some(end) = lines
            .iter()
            .position(|line| line.trim().eq_ignore_ascii_case("end"))
    {
        lines.drain(..=end);
    }
    Ok(ModuleUnit {
        module_name: name,
        module_kind: if class {
            ModuleKind::Class
        } else {
            ModuleKind::Procedural
        },
        attributes,
        source: lines.join("\n") + "\n",
    })
}

fn source_project(
    modules: Vec<ModuleUnit>,
    references: Vec<ProjectReference>,
) -> SymbolProjectManifest {
    SymbolProjectManifest {
        project_name: "VBAProject".into(),
        project_kind: ProjectKind::Source,
        modules,
        references,
        reference_projects: Vec::new(),
        conditional_constants: Default::default(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    }
}

pub struct Input {
    closure: Vec<SymbolProjectManifest>,
    formulas: Vec<String>,
}

/// Read a workbook, a project file, one module, or a `.json` list of modules
/// (`{"modules": [path], "references": [..], "formulas": [..]}`, paths beside the file).
pub fn load(path: &Path) -> Result<Input, String> {
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let mut formulas = Vec::new();
    let mut closure = match extension.as_str() {
        "bas" | "cls" => vec![source_project(vec![module(path)?], Vec::new())],
        "json" => {
            let list: Value = serde_json::from_str(&text(path)?).map_err(|err| err.to_string())?;
            let folder = path.parent().unwrap_or(Path::new("."));
            let items = |key: &str| list[key].as_array().cloned().unwrap_or_default();
            let mut modules: Vec<ModuleUnit> = Vec::new();
            for name in items("modules").iter().filter_map(Value::as_str) {
                let module = module(&folder.join(name))?;
                // Loose files of one folder can be versions of one module: the first counts.
                if !modules
                    .iter()
                    .any(|known| known.module_name.eq_ignore_ascii_case(&module.module_name))
                {
                    modules.push(module);
                }
            }
            formulas = items("formulas")
                .iter()
                .filter_map(|formula| formula.as_str().map(str::to_owned))
                .collect();
            let references = items("references")
                .iter()
                .map(|reference| ProjectReference::TypeLibrary {
                    name: reference["name"].as_str().unwrap_or_default().into(),
                    guid: reference["guid"].as_str().map(str::to_owned),
                    version_major: reference["major"].as_u64().map(|major| major as u16),
                    version_minor: reference["minor"].as_u64().map(|minor| minor as u16),
                    lcid: Some(0),
                    import_lib: None,
                })
                .collect();
            vec![source_project(modules, references)]
        }
        "basproj" | "vbp" => {
            calcvba_project::load_project_closure(path).map_err(|err| err.to_string())?
        }
        _ => vec![
            calcvba_office::OfficeFile::open(path)
                .and_then(|file| file.project.to_manifest())
                .map_err(|err| err.to_string())?,
        ],
    };
    for manifest in &mut closure {
        let has_excel = manifest.references.iter().any(|reference| {
            matches!(reference, ProjectReference::TypeLibrary { name, .. }
                if name.eq_ignore_ascii_case("Excel"))
        });
        if !has_excel {
            manifest.references.insert(
                0,
                ProjectReference::TypeLibrary {
                    name: "Excel".into(),
                    guid: Some(EXCEL_LIBID.into()),
                    version_major: None,
                    version_minor: None,
                    lcid: None,
                    import_lib: None,
                },
            );
        }
    }
    for module in closure
        .iter_mut()
        .flat_map(|manifest| &mut manifest.modules)
        .filter(|module| module.module_kind == ModuleKind::Form)
    {
        form_as_class(module);
    }
    if closure.iter().all(|manifest| manifest.modules.is_empty()) {
        return Err("no modules".into());
    }
    Ok(Input { closure, formulas })
}

/// The engines have no forms of their own, so a UserForm's code runs as a class with a default
/// instance. Its controls are names nothing declares, which hold Empty.
fn form_as_class(module: &mut ModuleUnit) {
    module.module_kind = ModuleKind::Class;
    module.attributes.vb_predeclared_id = true;
    module.attributes.host_document_type = None;
    module.source = module
        .source
        .lines()
        .map(|line| {
            if line.trim().eq_ignore_ascii_case("Option Explicit") {
                "\n".to_owned()
            } else {
                format!("{line}\n")
            }
        })
        .collect();
    let declared: BTreeSet<String> = drivers::procedures(&module.source)
        .into_iter()
        .map(|procedure| procedure.name.to_lowercase())
        .collect();
    for (name, parameters) in [
        ("Show", "Optional Modal As Variant"),
        ("Hide", ""),
        ("Repaint", ""),
        ("PrintForm", ""),
    ] {
        if !declared.contains(&name.to_lowercase()) {
            module
                .source
                .push_str(&format!("Public Sub {name}({parameters})\nEnd Sub\n"));
        }
    }
}

/// A key equal for two inputs with the same modules and references.
pub fn digest(input: &Input) -> String {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    for manifest in &input.closure {
        for module in &manifest.modules {
            module.module_name.hash(&mut hasher);
            module.source.hash(&mut hasher);
        }
        format!(
            "{:?}{:?}",
            manifest.references, manifest.conditional_constants
        )
        .hash(&mut hasher);
    }
    input.formulas.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

struct Stop {
    reason: String,
    /// Module and byte offset, when the compiler gives them.
    site: Option<(String, usize)>,
}

fn located(error: &LocatedBindError) -> Stop {
    let diagnostic: Diagnostic = error.to_diagnostic();
    let site = diagnostic
        .source
        .as_ref()
        .and_then(|source| Some((source.module.clone()?, source.span?.start as usize)));
    Stop {
        reason: error
            .to_string()
            .lines()
            .next()
            .unwrap_or_default()
            .to_owned(),
        site,
    }
}

fn bind(closure: &[SymbolProjectManifest]) -> Result<Vec<CoreProgram>, Stop> {
    let _scope =
        calcvba_com::ComPolicyScope::enter(|_, _| Err("native COM disabled for the survey".into()));
    let [manifest] = closure else {
        return calcvba_bind::bind_projects(closure, &CatalogTypeLibResolver).map_err(|error| {
            Stop {
                reason: error.to_string(),
                site: None,
            }
        });
    };
    let document = manifest
        .modules
        .iter()
        .any(|module| module.module_kind == ModuleKind::Document);
    if document {
        calcvba_bind::bind_workbook_for_execution(manifest, &CatalogTypeLibResolver, false)
            .map(|(core, _)| core)
    } else {
        calcvba_bind::bind_program_located(
            manifest,
            &CatalogTypeLibResolver,
            calcvba_symbol::portability::Mode::WindowsFaithful,
        )
    }
    .map(|core| vec![core])
    .map_err(|error| located(&error))
}

/// Bind the project, taking out procedures and declarations the compiler refuses.
fn bind_what_compiles(
    closure: &mut [SymbolProjectManifest],
    removed: &mut Vec<Value>,
) -> Result<Vec<CoreProgram>, String> {
    for _ in 0..600 {
        let stop = match bind(closure) {
            Ok(programs) => return Ok(programs),
            Err(stop) => stop,
        };
        let taken = stop.site.as_ref().and_then(|(name, offset)| {
            let module = closure
                .last_mut()?
                .modules
                .iter_mut()
                .find(|module| module.module_name.eq_ignore_ascii_case(name))?;
            drivers::remove_at(&mut module.source, *offset)
        });
        let Some(taken) = taken else {
            return Err(stop.reason);
        };
        let module = stop.site.map(|(module, _)| module).unwrap_or_default();
        removed.push(json!({"procedure": format!("{module}.{taken}"), "reason": stop.reason}));
    }
    Err("more than 600 compile errors".into())
}

fn bind_with_drivers(
    input: &Input,
    removed: &mut Vec<Value>,
) -> Result<(Vec<CoreProgram>, Vec<Driver>), String> {
    let mut closure = input.closure.clone();
    bind_what_compiles(&mut closure, removed)?;
    let mut skipped = BTreeSet::new();
    loop {
        let mut driven = closure.clone();
        let manifest = driven.last_mut().ok_or("empty project closure")?;
        let added = drivers::add_drivers(manifest, &input.formulas, &skipped);
        let stop = match bind(&driven) {
            Ok(programs) => return Ok((programs, added)),
            Err(stop) => stop,
        };
        let id = stop.site.as_ref().and_then(|(name, offset)| {
            let module = driven
                .last()?
                .modules
                .iter()
                .find(|module| module.module_name.eq_ignore_ascii_case(name))?;
            drivers::driver_at(&module.source, *offset)
        });
        let Some(id) = id.filter(|id| skipped.insert(*id)) else {
            return Err(format!("generated calls: {}", stop.reason));
        };
        if let Some(driver) = added.iter().find(|driver| driver.id == id) {
            emit(
                &json!({"status": "no-driver", "procedure": driver.procedure,
                "inputs": driver.inputs, "reason": stop.reason}),
            );
        }
    }
}

/// Elaborate, emptying each procedure the elaborator refuses.
fn elaborate(
    programs: &mut [CoreProgram],
    removed: &mut Vec<Value>,
) -> Result<Vec<CalcProgram>, String> {
    programs
        .iter_mut()
        .map(|program| {
            loop {
                let error = match calcvba_ir::elaborate::elaborate(program) {
                    Ok(program) => return Ok(program),
                    Err(error) => error.to_string(),
                };
                // The error names no procedure: find the one whose removal changes it.
                let culprit = (0..program.procs.len()).find(|index| {
                    let body = std::mem::take(&mut program.procs[*index].body);
                    if body.is_empty() {
                        return false;
                    }
                    let changed = calcvba_ir::elaborate::elaborate(program)
                        .err()
                        .is_none_or(|other| other.to_string() != error);
                    if !changed {
                        program.procs[*index].body = body;
                    }
                    changed
                });
                let Some(culprit) = culprit else {
                    return Err(error);
                };
                removed.push(json!({"procedure": program.procs[culprit].name, "reason": error}));
            }
        })
        .collect()
}

fn detail(run: &Observation) -> Value {
    let short = |text: String| text.chars().take(6_000).collect::<String>();
    json!({
        "result": short(format!("{:?}", run.outcome.result)),
        "unsupported": run.outcome.unsupported,
        "raised": run.outcome.raised,
        "err": short(format!("{:?}", run.outcome.err)),
        "output": short(format!("{:?}", run.output)),
        "denied": format!("{:?}", run.denied_host_calls),
        "requests": run.calls.iter().take(40).collect::<Vec<_>>(),
    })
}

fn first_difference<T: PartialEq + std::fmt::Debug>(vm3: &[T], jit: &[T]) -> Value {
    let short = |value: Option<&T>| format!("{value:?}").chars().take(1_500).collect::<String>();
    (0..vm3.len().max(jit.len()))
        .find(|index| vm3.get(*index) != jit.get(*index))
        .map_or(Value::Null, |index| {
            json!({"index": index, "vm3": short(vm3.get(index)), "jit": short(jit.get(index))})
        })
}

/// The first place two snapshots differ, as a path into them and the two values there.
fn state_difference(names: &[String], vm3: &[Canon], jit: &[Canon]) -> Value {
    fn part(value: &Canon) -> Vec<(String, &Canon)> {
        match value {
            Canon::Object { fields, .. } => fields
                .iter()
                .enumerate()
                .map(|(index, (name, value))| (format!(".{name}#{index}"), value))
                .collect(),
            Canon::Array { elements, .. }
            | Canon::Record {
                fields: elements, ..
            } => elements
                .iter()
                .enumerate()
                .map(|(index, value)| (format!("({index})"), value))
                .collect(),
            _ => Vec::new(),
        }
    }
    let Some(slot) = (0..vm3.len().max(jit.len())).find(|slot| vm3.get(*slot) != jit.get(*slot))
    else {
        return Value::Null;
    };
    let mut path = names.get(slot).cloned().unwrap_or_default();
    let (mut left, mut right) = (vm3.get(slot), jit.get(slot));
    while let (Some(a), Some(b)) = (left, right) {
        let (a, b) = (part(a), part(b));
        if a.len() != b.len()
            || a.iter()
                .map(|(name, _)| name)
                .ne(b.iter().map(|(name, _)| name))
        {
            break;
        }
        let Some(at) = (0..a.len()).find(|at| a[*at].1 != b[*at].1) else {
            break;
        };
        path.push_str(&a[at].0);
        (left, right) = (Some(a[at].1), Some(b[at].1));
    }
    let short = |value: Option<&Canon>| {
        let text = match value {
            Some(Canon::StringBytes(bytes)) => {
                let units: Vec<u16> = bytes
                    .chunks(2)
                    .map(|pair| u16::from_le_bytes([pair[0], *pair.get(1).unwrap_or(&0)]))
                    .collect();
                format!("{:?}", String::from_utf16_lossy(&units))
            }
            other => format!("{other:?}"),
        };
        text.chars().take(600).collect::<String>()
    };
    json!({"at": path, "vm3": short(left), "jit": short(right)})
}

fn stopped(run: &Observation) -> Option<&str> {
    // An unimplemented operation has an empty Ok result and a separate reason.
    if let Some(reason) = run.outcome.unsupported.as_deref() {
        return Some(reason);
    }
    match &run.outcome.result {
        Err(reason) if !run.outcome.raised => Some(reason),
        _ => None,
    }
}

fn out_of_budget(run: &Observation) -> bool {
    stopped(run).is_some_and(|reason| reason.contains("budget exhausted"))
}

/// Compare the reference result across builds of the same source. Stream the full
/// observation as text: hashing slices directly would include target-sized lengths.
fn result_digest(run: &Observation) -> String {
    use std::fmt::{self, Write};
    use std::hash::{DefaultHasher, Hasher};

    struct Digest(DefaultHasher);
    impl Write for Digest {
        fn write_str(&mut self, text: &str) -> fmt::Result {
            self.0.write(text.as_bytes());
            Ok(())
        }
    }
    let mut digest = Digest(DefaultHasher::new());
    write!(digest, "{run:?}").expect("writing to a hasher cannot fail");
    format!("{:016x}", digest.0.finish())
}

fn compared(comparison: &Comparison, names: &[String]) -> Value {
    let (vm3, jit) = (&comparison.vm3, &comparison.jit);
    let mut differences = comparison.differences();
    let status = match (stopped(vm3), stopped(jit)) {
        (Some(_), Some(_)) if out_of_budget(vm3) && out_of_budget(jit) => {
            // Both were stopped on the way: the shorter list of requests starts the longer one.
            let length = vm3.calls.len().min(jit.calls.len());
            if vm3.calls[..length] == jit.calls[..length] {
                "both-over-budget"
            } else {
                differences.push("host requests");
                "different"
            }
        }
        (Some(a), Some(b)) if a == b => "both-stopped",
        (Some(_), None) => "vm3-stopped",
        (None, Some(_)) => "jit-stopped",
        (Some(_), Some(_)) => "different",
        (None, None) if !differences.is_empty() => "different",
        (None, None) if comparison.has_opaque_values() => "matched-with-opaque-values",
        (None, None) if vm3.outcome.raised => "matched-error",
        (None, None) => "matched",
    };
    let mut row = json!({"status": status, "requests": vm3.calls.len(),
        "err": vm3.outcome.err.number, "digest": result_digest(vm3)});
    if !vm3.denied_host_calls.is_empty() {
        row["denied"] = json!(format!("{:?}", vm3.denied_host_calls));
    }
    if status == "both-stopped" {
        row["reason"] = json!(stopped(vm3));
    }
    if status == "different" || status.ends_with("3-stopped") || status == "jit-stopped" {
        row["differences"] = json!(differences);
        row["vm3"] = detail(vm3);
        row["jit"] = detail(jit);
        row["requests_at"] = first_difference(&vm3.calls, &jit.calls);
        row["state_at"] = state_difference(names, &vm3.state, &jit.state);
    }
    row
}

/// `few` limits the first run to [`FEW_STEPS`].
pub fn run(path: &Path, first: usize, few: bool) {
    let input = match load(path) {
        Ok(input) => input,
        Err(reason) => return emit(&json!({"status": "input", "reason": reason})),
    };
    let mut removed = Vec::new();
    let (mut core, drivers) = match bind_with_drivers(&input, &mut removed) {
        Ok(bound) => bound,
        Err(reason) => return emit(&json!({"status": "compile", "reason": reason})),
    };
    let (programs, linked) = loop {
        // Kept for the life of this process: the compiled image borrows them.
        let programs: &'static [CalcProgram] = match elaborate(&mut core, &mut removed) {
            Ok(programs) => programs.leak(),
            Err(reason) => return emit(&json!({"status": "compile", "reason": reason})),
        };
        emit(&json!({"begin": "jit compile"}));
        let refusal = match LinkedProject::compile(programs) {
            Ok(linked) => break (programs, linked),
            Err(error) => error.to_string(),
        };
        // Report the refused procedure, and compare the rest of the project without it.
        let culprit = core
            .iter_mut()
            .flat_map(|program| &mut program.procs)
            .filter(|procedure| !procedure.body.is_empty() && refusal.contains(&procedure.name))
            .max_by_key(|procedure| procedure.name.len());
        let reason: String = refusal.chars().take(1_500).collect();
        let Some(culprit) = culprit else {
            return emit(&json!({"status": "jit-refused", "reason": reason}));
        };
        emit(&json!({"status": "jit-refused", "procedure": culprit.name, "reason": reason}));
        culprit.body.clear();
    };
    if first == 0 {
        for mut row in removed {
            row["status"] = json!("not-compiled");
            emit(&row);
        }
    }
    let names: Vec<String> = programs
        .iter()
        .flat_map(|program| program.globals.iter().map(|global| global.name.clone()))
        .collect();
    let documents: Vec<(String, String)> = input
        .closure
        .iter()
        .flat_map(|manifest| &manifest.modules)
        .filter(|module| module.module_kind == ModuleKind::Document)
        .map(|module| {
            let class = module
                .attributes
                .host_document_type
                .as_deref()
                .and_then(|class| class.rsplit('.').next())
                .unwrap_or("Worksheet");
            (module.module_name.clone(), class.to_owned())
        })
        .collect();
    let functions = &programs.last().expect("a compiled project").funcs;
    emit(&json!({"runs": drivers.len()}));
    for (index, driver) in drivers.iter().enumerate().skip(first) {
        let entry = functions.iter().position(|function| {
            function.name.eq_ignore_ascii_case(&driver.entry)
                || driver
                    .entry
                    .rsplit('.')
                    .next()
                    .is_some_and(|name| function.name.eq_ignore_ascii_case(name))
        });
        let Some(entry) = entry.map(FuncId) else {
            emit(
                &json!({"status": "no-driver", "procedure": driver.procedure,
                "inputs": driver.inputs, "reason": "the generated procedure is missing"}),
            );
            continue;
        };
        let observe = |executor, steps| {
            emit(
                &json!({"begin": format!("{executor:?}").to_lowercase(), "run": index,
                "procedure": driver.procedure, "inputs": driver.inputs}),
            );
            linked.observe(executor, entry, &documents, steps)
        };
        let compare = |steps| Comparison {
            vm3: observe(Executor::Vm3, steps),
            jit: observe(Executor::Jit, steps),
        };
        let mut steps = if few && index == first {
            FEW_STEPS
        } else {
            STEPS
        };
        let mut comparison = compare(steps);
        // The engines count steps differently: one may finish a long run the other did not.
        if out_of_budget(&comparison.vm3) != out_of_budget(&comparison.jit) {
            steps *= 10;
            comparison = compare(steps);
        }
        let mut row = compared(&comparison, &names);
        row["step_limit"] = json!(steps);
        row["procedure"] = json!(driver.procedure);
        row["inputs"] = json!(driver.inputs);
        row["run"] = json!(index);
        emit(&row);
    }
    emit(&json!({"done": true}));
}

#[test]
fn survey_reports_unsupported_runs_and_digests_module_state() {
    let observation = || Observation {
        outcome: calcvba_differential::RunOutcome {
            result: Ok(Vec::new()),
            err: Default::default(),
            raised: false,
            unsupported: None,
            handle_balance: None,
        },
        output: Vec::new(),
        files: Default::default(),
        cells: Vec::new(),
        denied_host_calls: Vec::new(),
        state: vec![Canon::Empty],
        calls: Vec::new(),
    };
    let mut comparison = Comparison {
        vm3: observation(),
        jit: observation(),
    };
    let original = compared(&comparison, &[]);
    assert_eq!(original["status"], "matched");
    comparison.vm3.state[0] = Canon::Null;
    comparison.jit.state[0] = Canon::Null;
    assert_ne!(original["digest"], compared(&comparison, &[])["digest"]);
    comparison.vm3.outcome.unsupported = Some("missing operation".into());
    let row = compared(&comparison, &[]);
    assert_eq!(row["status"], "vm3-stopped");
    assert_eq!(row["vm3"]["unsupported"], "missing operation");
}

/// Print the modules a survey run compiles, generated calls included.
pub fn print_source(path: &Path) {
    let bound = load(path).and_then(|input| {
        let mut closure = input.closure.clone();
        bind_what_compiles(&mut closure, &mut Vec::new())?;
        let manifest = closure.last_mut().ok_or("empty project closure")?;
        drivers::add_drivers(manifest, &input.formulas, &BTreeSet::new());
        Ok(closure)
    });
    match bound {
        Ok(closure) => {
            for module in closure.iter().flat_map(|manifest| &manifest.modules) {
                println!(
                    "' ==== {} {:?}\n{}",
                    module.module_name, module.module_kind, module.source
                );
            }
        }
        Err(reason) => println!("{reason}"),
    }
}
