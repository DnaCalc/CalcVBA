//! Portability analysis for source projects and compiled [`OxImage`] / [`OxProgram`] units.
//!
//! Uses the same portability matrix, Win32 `Declare` shim table, portable COM registry,
//! and mode enforcement rules as the source analyzer in `calcvba_symbol::portability`.

mod effects;
mod outside;
mod values;

use std::collections::HashMap;

use calcvba_bundle::{DeclareParamType, ExportTarget, ExportToken, NativeImplId};
use calcvba_diagnostics::Diagnostic;
use calcvba_ir::com::ComInterface;
use calcvba_ir::inst::{CalcAsNew, CalcInst};
use calcvba_ir::value::{CalcArg, CalcCallArg, CalcConst, CalcNativeCallee, CalcOperand};
use calcvba_ir::{CalcImage, CalcProgram, CalcTerminator};
use calcvba_symbol::portability::{
    BrowserServices, FeatureClass, Finding, Host, Mode, PortabilityEffect, Report, Support,
    com_activation_support, declare_support, enforce_report, is_class_moniker,
    looks_like_windows_path, lookup_matrix, verdict_for_support,
};
use values::{Value, Values};

const DYNAMIC_ACTIVATION_ARGUMENTS: &str = "dynamic activation pathname or server";

/// Inspect a compiled `.oxi` image against the portability matrix for `host`.
pub fn check_image(image: &CalcImage, host: Host) -> Report {
    check_image_with_browser_services(image, host, BrowserServices::default())
}

/// Decode and inspect serialized `.oxi` bytes against the portability matrix for `host`.
pub fn check_image_bytes(bytes: &[u8], host: Host) -> Result<Report, String> {
    let image = CalcImage::from_bytes(bytes).map_err(|error| error.to_string())?;
    Ok(check_image(&image, host))
}

/// Inspect a compiled `.oxi` image with explicit browser host services.
pub fn check_image_with_browser_services(
    image: &CalcImage,
    host: Host,
    browser: BrowserServices,
) -> Report {
    let programs = image.program_refs();
    check_programs(&programs, host, browser)
}

/// Combine source locations with effects over the compiled closure. A static
/// check never resolves registered type libraries or activates host objects.
pub fn check_source_projects(
    projects: &[calcvba_symbol::manifest::SymbolProjectManifest],
    host: Host,
) -> Result<Report, String> {
    struct SourceTypes;
    impl calcvba_symbol::TypeLibResolver for SourceTypes {
        fn resolve(
            &self,
            _request: &calcvba_com::TypeLibResolveRequest,
        ) -> Option<calcvba_com::TypeLibMetadataBlob> {
            None
        }

        fn dictionary_source(&self) -> calcvba_symbol::DictionarySource {
            calcvba_symbol::DictionarySource::Engine
        }
    }

    let mut report = calcvba_symbol::portability::check_project(projects, host)?;
    if let Ok(units) = crate::bind_projects_with_source_procedures(projects, &SourceTypes)
        && let Ok(mut programs) = units
            .iter()
            .map(|unit| calcvba_ir::elaborate::elaborate(&unit.core))
            .collect::<Result<Vec<_>, _>>()
    {
        for (program, project) in programs.iter_mut().zip(projects) {
            program.mac_dialect = calcvba_symbol::portability::is_mac_dialect(project);
        }
        let programs: Vec<_> = programs.iter().collect();
        let bound = check_bound_projects(&units, &programs, host, BrowserServices::default());
        let originals = source_names(&units, &programs);
        report.procedures = bound
            .procedures
            .into_iter()
            .enumerate()
            .filter_map(|(index, mut effects)| {
                let original = originals.get(&index)?;
                effects.module.clone_from(&original.module);
                effects.procedure.clone_from(&original.name);
                Some(effects)
            })
            .collect();
        report.effects_complete = bound.effects_complete;
        report.outside = bound.outside;
    }
    Ok(report)
}

/// The source procedure each function of a bound closure comes from; none for the ones the
/// engine supplies.
fn source_names<'a>(
    units: &'a [crate::BoundSourceProject],
    programs: &[&CalcProgram],
) -> HashMap<usize, &'a crate::ModuleProcedure> {
    let mut names = HashMap::new();
    let mut offset = 0;
    for (unit, program) in units.iter().zip(programs) {
        names.extend(
            unit.procedures
                .iter()
                .map(|proc| (offset + proc.index, proc)),
        );
        offset += program.funcs.len();
    }
    names
}

/// [`check_programs`] for the elaborated `programs` of `units`, in the same order. `outside`
/// names the source's modules and procedures and leaves out the engine's own code;
/// `procedures` has one row for each function.
pub fn check_bound_projects(
    units: &[crate::BoundSourceProject],
    programs: &[&CalcProgram],
    host: Host,
    browser: BrowserServices,
) -> Report {
    let names = source_names(units, programs);
    let mut refused = HashMap::new();
    let mut offset = 0;
    for (unit, program) in units.iter().zip(programs) {
        refused.extend(
            unit.refused
                .iter()
                .map(|(index, why)| (offset + index, why.as_str())),
        );
        offset += program.funcs.len();
    }
    check_programs_of(programs, host, browser, &|index, _, _| {
        let original = names.get(&index)?;
        Some(SourceFunction {
            module: original.module.clone(),
            name: original.name.clone(),
            refused: refused.get(&index).copied(),
        })
    })
}

/// Enforce `mode` against a compiled `.oxi` image before linking or execution.
pub fn enforce_image(
    mode: Mode,
    image: &CalcImage,
    host: Host,
    browser: BrowserServices,
) -> Result<Vec<Diagnostic>, Box<Diagnostic>> {
    if mode != Mode::Strict {
        return Ok(Vec::new());
    }
    enforce_report(
        mode,
        check_image_with_browser_services(image, host, browser),
    )
}

/// Inspect a slice of elaborated [`OxProgram`]s against the portability matrix.
pub fn check_programs(programs: &[&CalcProgram], host: Host, browser: BrowserServices) -> Report {
    check_programs_of(programs, host, browser, &|_, module, name| {
        Some(SourceFunction {
            module: module.to_owned(),
            name: name.to_owned(),
            refused: None,
        })
    })
}

/// What the source says of a function.
struct SourceFunction<'a> {
    module: String,
    name: String,
    /// Why the compiler set its body aside ([`crate::BoundSourceProject::refused`]).
    refused: Option<&'a str>,
}

/// Finds a function in the source by its place in the closure and the names it has in its
/// program.
type SourceName<'a> = dyn Fn(usize, &str, &str) -> Option<SourceFunction<'a>> + 'a;

/// [`check_programs`], where `source` names each function; `None` for one the engine supplies.
fn check_programs_of(
    programs: &[&CalcProgram],
    host: Host,
    browser: BrowserServices,
    source: &SourceName<'_>,
) -> Report {
    let mut report = Report::new(host);
    let library = calcvba_bundle::vba_library_bundle();
    let offsets: Vec<_> = programs
        .iter()
        .scan(0, |next, unit| {
            let offset = *next;
            *next += unit.funcs.len();
            Some(offset)
        })
        .collect();
    let mut graph = Vec::new();
    let mut uses = outside::Uses::new(host, browser);

    for (unit, program) in programs.iter().enumerate() {
        let project = if program.unit_name.is_empty() {
            "OxImage"
        } else {
            program.unit_name.as_str()
        };

        // 1. All Declare Lib external calls (including unreachable ones retained in the image).
        let mut declares = HashMap::new();
        for desc in &program.external_calls {
            let params: Vec<(&str, bool)> = desc
                .param_types
                .iter()
                .zip(
                    desc.param_by_ref
                        .iter()
                        .copied()
                        .chain(std::iter::repeat(true)),
                )
                .map(|(ty, by_ref)| (declare_param_name(*ty), by_ref))
                .collect();
            let result = desc.return_type.map(declare_param_name);
            let entry = if desc.alias.is_empty() {
                desc.declared_name.as_str()
            } else {
                desc.alias.as_str()
            };
            let (class, support) = declare_support(
                &desc.library,
                Some(entry),
                &params,
                result,
                desc.ordinal_alias,
                host,
                program.mac_dialect,
            );
            let detail = format!("{}!{entry}", desc.library);
            declares.insert(
                desc.descriptor_id,
                PortabilityEffect {
                    feature: "Declare".into(),
                    detail: Some(detail.clone()),
                    verdict: support,
                },
            );
            record(
                &mut report,
                project,
                None,
                "Declare",
                class,
                support,
                Some(detail),
                None,
            );
        }

        // 2. Class `As New` COM fields.
        for class in &program.classes {
            for field in &class.as_new_fields {
                if let CalcAsNew::ComClass { prog_id } = &field.binding {
                    let support = com_activation_support(
                        false,
                        Some(prog_id),
                        true,
                        host,
                        browser,
                        program.mac_dialect,
                    );
                    record(
                        &mut report,
                        project,
                        Some(&class.name),
                        "CreateObject",
                        FeatureClass::Windows,
                        support,
                        Some(prog_id.clone()),
                        None,
                    );
                    uses.field(program, project, &class.name, prog_id);
                }
            }
        }

        // 3. Retained early-bound COM interfaces.
        for interface in &program.com_interfaces {
            let ComInterface::Com(meta) = interface else {
                continue;
            };
            let support = if host == Host::Windows && !program.mac_dialect {
                Support::Native
            } else {
                Support::Reject
            };
            record(
                &mut report,
                project,
                None,
                "Early-bound reference",
                FeatureClass::Windows,
                support,
                Some(meta.name.clone()),
                None,
            );
        }

        // 4. Instructions across every compiled procedure.
        let mut modules: HashMap<_, _> = program
            .exports
            .iter()
            .filter_map(|export| match (&export.token, export.target) {
                (ExportToken::ModuleFunc { module, .. }, ExportTarget::Proc(index)) => {
                    Some((index, module.as_str()))
                }
                _ => None,
            })
            .collect();
        for class in &program.classes {
            modules.extend(
                class
                    .methods
                    .iter()
                    .map(|method| method.proc)
                    .chain(class.initialize)
                    .chain(class.terminate)
                    .map(|proc| (proc.0, class.name.as_str())),
            );
        }
        for (index, func) in program.funcs.iter().enumerate() {
            let first_finding = report.findings.len();
            let module = modules
                .get(&index)
                .copied()
                .or_else(|| func.name.split_once('.').map(|(module, _)| module))
                .unwrap_or_default();
            let mut procedure = effects::Procedure {
                project: project.into(),
                module: module.into(),
                name: func.name.rsplit('.').next().unwrap_or(&func.name).into(),
                entry: func.entry.0,
                blocks: Vec::with_capacity(func.blocks.len()),
                dynamic_control: false,
            };
            let gosub_returns: Vec<_> = func
                .blocks
                .iter()
                .filter_map(|block| match &block.terminator {
                    CalcTerminator::GoSub { ret, .. } => Some(ret.0),
                    _ => None,
                })
                .collect();
            for block in &func.blocks {
                let mut footprint = effects::Block::default();
                match &block.terminator {
                    CalcTerminator::Jump(target) => footprint.successors.push(target.0),
                    CalcTerminator::Branch {
                        cond,
                        then_blk,
                        else_blk,
                    } => match cond {
                        CalcOperand::Const(CalcConst::Bool(true)) => {
                            footprint.successors.push(then_blk.0)
                        }
                        CalcOperand::Const(CalcConst::Bool(false)) => {
                            footprint.successors.push(else_blk.0)
                        }
                        _ => footprint.successors.extend([then_blk.0, else_blk.0]),
                    },
                    CalcTerminator::GoSub { target, .. } => footprint.successors.push(target.0),
                    CalcTerminator::GoSubReturn => footprint.successors.extend(&gosub_returns),
                    CalcTerminator::Resume
                    | CalcTerminator::ResumeNext
                    | CalcTerminator::ResumeLabel(_) => procedure.dynamic_control = true,
                    _ => {}
                }
                footprint
                    .successors
                    .retain(|target| *target < func.blocks.len());
                procedure.dynamic_control |= block
                    .instrs
                    .iter()
                    .any(|inst| matches!(inst, CalcInst::SetErrorHandler(_)));
                procedure.blocks.push(footprint);
            }
            let flow = values::Flow::new(program, library, func);
            let entries = flow.entries(&procedure);
            let known = source(offsets[unit] + index, module, &procedure.name);
            if let Some(why) = known.as_ref().and_then(|known| known.refused)
                && let Some(entry) = procedure.blocks.get_mut(procedure.entry)
            {
                let effect = PortabilityEffect {
                    feature: "Procedure the compiler refuses".into(),
                    detail: Some(why.to_owned()),
                    verdict: Support::Reject,
                };
                entry.may.insert(effect.clone());
                entry.must.insert(effect);
            }
            let reader = known.map(|known| {
                outside::Reader::new(
                    program,
                    library,
                    func,
                    (project.to_owned(), known.module, known.name),
                    procedure.dynamic_control,
                )
            });
            for ((block, footprint), mut values) in
                func.blocks.iter().zip(&mut procedure.blocks).zip(entries)
            {
                let line = func.lines.at(block.id).map(|(_, line)| line);
                for inst in &block.instrs {
                    if let Some(reader) = &reader {
                        uses.read(reader, inst, &values, line);
                    }
                    let start = report.findings.len();
                    check_inst(
                        &mut report,
                        project,
                        module,
                        program,
                        library,
                        inst,
                        &values,
                        host,
                        browser,
                    );
                    for finding in &report.findings[start..] {
                        if matches!(
                            finding.detail.as_deref(),
                            Some("dynamic or omitted ProgID" | DYNAMIC_ACTIVATION_ARGUMENTS)
                        ) {
                            footprint.unknown = true;
                        } else if finding.class != FeatureClass::Pure
                            && finding.feature != "Windows path"
                        {
                            let effect = PortabilityEffect {
                                feature: finding.feature.clone(),
                                detail: finding.detail.clone(),
                                verdict: finding.verdict,
                            };
                            if !matches!(inst, CalcInst::AsNew { .. }) {
                                footprint.must.insert(effect.clone());
                            }
                            footprint.may.insert(effect);
                        }
                    }
                    match inst {
                        CalcInst::CallProc { proc, .. } if proc.0 < program.funcs.len() => {
                            footprint.calls.push(offsets[unit] + proc.0)
                        }
                        CalcInst::CallExtern { import, .. } => {
                            if let Some(import) = program.imports.get(import.0)
                                && !import.unit.eq_ignore_ascii_case("VBA")
                            {
                                if let Some(target) = resolve_import(programs, &offsets, import) {
                                    footprint.calls.push(target);
                                } else {
                                    footprint.unknown = true;
                                }
                            }
                        }
                        CalcInst::CallNative {
                            callee: CalcNativeCallee::Declare { descriptor_id },
                            ..
                        } => {
                            if let Some(effect) = declares.get(descriptor_id) {
                                footprint.may.insert(effect.clone());
                                footprint.must.insert(effect.clone());
                            }
                        }
                        CalcInst::CallNative {
                            callee: CalcNativeCallee::Builtin(NativeImplId::EvaluateForeign),
                            ..
                        } => footprint.unknown = true,
                        CalcInst::NewObject { class, .. } => {
                            if let Some(init) = program
                                .classes
                                .get(class.0)
                                .and_then(|class| class.initialize)
                                && init.0 < program.funcs.len()
                            {
                                footprint.calls.push(offsets[unit] + init.0);
                            }
                        }
                        CalcInst::CallProcRef { target, .. } => match values.get(target) {
                            Some(Value::Procedure(proc)) if proc.0 < program.funcs.len() => {
                                footprint.calls.push(offsets[unit] + proc.0);
                            }
                            _ => footprint.unknown = true,
                        },
                        CalcInst::ComCallLate {
                            name,
                            recv,
                            args,
                            default_member: false,
                            ..
                        } if name.eq_ignore_ascii_case("Run")
                            && values.get(recv) == Some(Value::Application) =>
                        {
                            record_run_target(footprint, program, offsets[unit], args, &values);
                        }
                        CalcInst::ComCallEarly {
                            method, recv, args, ..
                        } if values.get(recv) == Some(Value::Application)
                            && program
                                .com_method(*method)
                                .is_some_and(|m| m.name.eq_ignore_ascii_case("Run")) =>
                        {
                            record_run_target(footprint, program, offsets[unit], args, &values);
                        }
                        CalcInst::CallByName { .. }
                        | CalcInst::ComCallEarly { .. }
                        | CalcInst::ComCallLate { .. }
                        | CalcInst::NewExtern { .. }
                        | CalcInst::PredeclaredExtern { .. } => footprint.unknown = true,
                        _ => {}
                    }
                    flow.step(&mut values, inst);
                }
            }
            for finding in &mut report.findings[first_finding..] {
                finding.procedure = Some(procedure.name.clone());
            }
            graph.push(procedure);
        }
    }

    report.procedures = effects::solve(graph);
    report.effects_complete = true;
    report.outside = uses.finish();
    report
}

fn record_run_target(
    footprint: &mut effects::Block,
    program: &CalcProgram,
    offset: usize,
    args: &[CalcCallArg],
    values: &Values,
) {
    // Workbook selection and late-bound dispatch still happen at run time.
    footprint.unknown = true;
    let arguments = view_call_args(args, values);
    let Some(target) = arguments.first().and_then(CallArgView::literal) else {
        return;
    };
    let mut candidates = program.exports.iter().filter_map(|export| {
        let (ExportToken::ModuleFunc { module, member, .. }, ExportTarget::Proc(index)) =
            (&export.token, export.target)
        else {
            return None;
        };
        let matches = match target.split_once('.') {
            Some((qualifier, procedure)) => {
                qualifier.eq_ignore_ascii_case(module) && procedure.eq_ignore_ascii_case(member)
            }
            None => target.eq_ignore_ascii_case(member),
        };
        (matches && index < program.funcs.len()).then_some(index)
    });
    if let Some(index) = candidates.next()
        && candidates.next().is_none()
    {
        footprint.may_calls.push(offset + index);
    }
}

fn resolve_import(
    programs: &[&CalcProgram],
    offsets: &[usize],
    import: &calcvba_bundle::BundleImport,
) -> Option<usize> {
    let (unit, program) = programs
        .iter()
        .enumerate()
        .find(|(_, program)| program.unit_name.eq_ignore_ascii_case(&import.unit))?;
    let export = program
        .exports
        .iter()
        .find(|export| export.token.matches(&import.token))?;
    match export.target {
        ExportTarget::Proc(index) if index < program.funcs.len() => Some(offsets[unit] + index),
        _ => None,
    }
}

fn declare_param_name(ty: DeclareParamType) -> &'static str {
    match ty {
        DeclareParamType::Any => "Any",
        DeclareParamType::Byte => "Byte",
        DeclareParamType::Boolean => "Boolean",
        DeclareParamType::Integer => "Integer",
        DeclareParamType::Long => "Long",
        DeclareParamType::LongLong => "LongLong",
        DeclareParamType::LongPtr => "LongPtr",
        DeclareParamType::Single => "Single",
        DeclareParamType::Double => "Double",
        DeclareParamType::Currency => "Currency",
        DeclareParamType::Date => "Date",
        DeclareParamType::String | DeclareParamType::Variant | DeclareParamType::Array => "",
    }
}

#[allow(clippy::too_many_arguments)]
fn record(
    report: &mut Report,
    project: &str,
    module: Option<&str>,
    feature: &str,
    class: FeatureClass,
    support: Support,
    detail: Option<String>,
    mac_dialect: Option<&'static str>,
) {
    report.verdict = report.verdict.max(verdict_for_support(support));
    report.findings.push(Finding {
        project: project.to_owned(),
        module: module.filter(|name| !name.is_empty()).map(str::to_owned),
        procedure: None,
        line: None,
        feature: feature.to_owned(),
        class,
        verdict: support,
        detail,
        mac_dialect,
    });
}

#[allow(clippy::too_many_arguments)]
fn record_matrix(
    report: &mut Report,
    project: &str,
    module: Option<&str>,
    area: &str,
    name: &str,
    label: Option<&str>,
    detail: Option<String>,
    host: Host,
    browser: BrowserServices,
) {
    if let Some((class, support, mac_dialect)) = lookup_matrix(area, name, host, browser) {
        record(
            report,
            project,
            module,
            label.unwrap_or_else(|| name.trim_end_matches("/$")),
            class,
            support,
            detail,
            Some(mac_dialect),
        );
    }
}

fn check_operand_path(
    report: &mut Report,
    project: &str,
    module: &str,
    operand: &CalcOperand,
    host: Host,
) {
    if let CalcOperand::Const(CalcConst::Str(text)) = operand
        && looks_like_windows_path(text)
    {
        let support = if host == Host::Windows {
            Support::Native
        } else {
            Support::Shim
        };
        record(
            report,
            project,
            Some(module),
            "Windows path",
            FeatureClass::Shim,
            support,
            Some(text.clone()),
            None,
        );
    }
}

enum CallArgView {
    Known(Value),
    Omitted,
    Dynamic,
}

impl CallArgView {
    fn literal(&self) -> Option<&str> {
        match self {
            Self::Known(value) => value.literal(),
            _ => None,
        }
    }

    fn path(&self) -> Option<String> {
        match self {
            Self::Known(value) => value.path(),
            _ => None,
        }
    }
}

fn view_call_args(args: &[CalcCallArg], values: &Values) -> Vec<CallArgView> {
    args.iter()
        .map(|arg| match arg {
            CalcCallArg::Operand(value)
            | CalcCallArg::ByValOverride(value)
            | CalcCallArg::Named { value, .. } => values
                .get(value)
                .map_or(CallArgView::Dynamic, CallArgView::Known),
            CalcCallArg::ByRef(place) => values
                .at(*place)
                .map_or(CallArgView::Dynamic, CallArgView::Known),
            CalcCallArg::Omitted => CallArgView::Omitted,
            _ => CallArgView::Dynamic,
        })
        .collect()
}

enum BuiltinCall<'a> {
    Native(NativeImplId, &'a [CalcCallArg]),
    Library(NativeImplId, &'a [CalcArg]),
}

impl BuiltinCall<'_> {
    fn id(&self) -> NativeImplId {
        match self {
            Self::Native(id, _) | Self::Library(id, _) => *id,
        }
    }

    fn arguments(&self, values: &Values) -> Vec<CallArgView> {
        match self {
            Self::Native(_, args) => view_call_args(args, values),
            Self::Library(_, args) => args
                .iter()
                .map(|arg| match arg {
                    CalcArg::Omitted => CallArgView::Omitted,
                    CalcArg::ByVal(value) => values
                        .get(value)
                        .map_or(CallArgView::Dynamic, CallArgView::Known),
                    CalcArg::ByRef(place) => values
                        .at(*place)
                        .map_or(CallArgView::Dynamic, CallArgView::Known),
                })
                .collect(),
        }
    }
}

fn builtin_call<'a>(
    program: &CalcProgram,
    library: &calcvba_bundle::Bundle,
    inst: &'a CalcInst,
) -> Option<BuiltinCall<'a>> {
    match inst {
        CalcInst::CallNative {
            callee: CalcNativeCallee::Builtin(id),
            args,
            ..
        } => Some(BuiltinCall::Native(*id, args)),
        CalcInst::CallExtern { import, args, .. } => {
            let import = program.imports.get(import.0)?;
            if !import.unit.eq_ignore_ascii_case("VBA") {
                return None;
            }
            let export = library
                .exports
                .iter()
                .find(|e| e.token.matches(&import.token))?;
            let ExportTarget::Proc(proc) = export.target else {
                return None;
            };
            let calcvba_bundle::NativeBody::Library(id) = library.procedures.get(proc)?.native?
            else {
                return None;
            };
            Some(BuiltinCall::Library(id, args))
        }
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn check_builtin(
    report: &mut Report,
    project: &str,
    module: &str,
    id: NativeImplId,
    args: &[CallArgView],
    host: Host,
    browser: BrowserServices,
    mac_dialect: bool,
) {
    use NativeImplId::*;
    let path = || args.first().and_then(CallArgView::path);
    let path_pair = || {
        let source = path();
        let destination = args.get(1).and_then(CallArgView::path);
        (source.is_some() || destination.is_some()).then(|| {
            format!(
                "{} -> {}",
                source.as_deref().unwrap_or("?"),
                destination.as_deref().unwrap_or("?")
            )
        })
    };
    match id {
        CreateObject | NewComObject | GetObject => {
            let moniker = (id == GetObject)
                .then(|| args.first()?.literal())
                .flatten()
                .filter(|path| is_class_moniker(path));
            let is_get = id == GetObject && moniker.is_none();
            let prog_id =
                moniker.or_else(|| args.get(usize::from(is_get)).and_then(CallArgView::literal));
            let activation_arg = args.get(usize::from(!is_get));
            let can_activate = match activation_arg {
                None | Some(CallArgView::Omitted) => Some(!is_get),
                Some(arg) => arg.literal().map(str::is_empty),
            };
            let support_if = |can_activate| {
                com_activation_support(is_get, prog_id, can_activate, host, browser, mac_dialect)
            };
            let support = support_if(can_activate.unwrap_or(false));
            let conditional_activation = can_activate.is_none() && support != support_if(true);
            let label = if id == GetObject {
                "GetObject"
            } else {
                "CreateObject"
            };
            let detail = Some(if conditional_activation {
                DYNAMIC_ACTIVATION_ARGUMENTS.into()
            } else {
                prog_id
                    .map(str::to_owned)
                    .unwrap_or_else(|| "dynamic or omitted ProgID".into())
            });
            record(
                report,
                project,
                Some(module),
                label,
                FeatureClass::Windows,
                support,
                detail,
                None,
            );
        }
        Shell => record_matrix(
            report,
            project,
            Some(module),
            "Interaction",
            "Shell",
            None,
            None,
            host,
            browser,
        ),
        SendKeys => record_matrix(
            report,
            project,
            Some(module),
            "Interaction",
            "SendKeys",
            None,
            None,
            host,
            browser,
        ),
        AppActivate => record_matrix(
            report,
            project,
            Some(module),
            "Interaction",
            "AppActivate",
            None,
            None,
            host,
            browser,
        ),
        MacScript => record_matrix(
            report,
            project,
            Some(module),
            "Interaction",
            "MacScript",
            None,
            None,
            host,
            browser,
        ),
        AppleScriptTask => record_matrix(
            report,
            project,
            Some(module),
            "Interaction",
            "AppleScriptTask",
            None,
            None,
            host,
            browser,
        ),
        GrantAccessToMultipleFiles => record_matrix(
            report,
            project,
            Some(module),
            "Interaction",
            "GrantAccessToMultipleFiles",
            None,
            None,
            host,
            browser,
        ),
        Environ => record_matrix(
            report,
            project,
            Some(module),
            "Interaction",
            "Environ/$",
            None,
            None,
            host,
            browser,
        ),
        GetSetting => record_matrix(
            report,
            project,
            Some(module),
            "Interaction",
            "GetSetting",
            None,
            None,
            host,
            browser,
        ),
        GetAllSettings => record_matrix(
            report,
            project,
            Some(module),
            "Interaction",
            "GetAllSettings",
            None,
            None,
            host,
            browser,
        ),
        SaveSetting => record_matrix(
            report,
            project,
            Some(module),
            "Interaction",
            "SaveSetting",
            None,
            None,
            host,
            browser,
        ),
        DeleteSetting => record_matrix(
            report,
            project,
            Some(module),
            "Interaction",
            "DeleteSetting",
            None,
            None,
            host,
            browser,
        ),
        Dir => record_matrix(
            report,
            project,
            Some(module),
            "FileSystem",
            "Dir",
            None,
            path(),
            host,
            browser,
        ),
        FileChDir => record_matrix(
            report,
            project,
            Some(module),
            "FileSystem",
            "ChDir",
            None,
            path(),
            host,
            browser,
        ),
        FileChDrive => record_matrix(
            report,
            project,
            Some(module),
            "FileSystem",
            "ChDrive",
            None,
            None,
            host,
            browser,
        ),
        FileCurDir => record_matrix(
            report,
            project,
            Some(module),
            "FileSystem",
            "CurDir/$",
            None,
            None,
            host,
            browser,
        ),
        FileCopy => record_matrix(
            report,
            project,
            Some(module),
            "FileSystem",
            "FileCopy",
            None,
            path_pair(),
            host,
            browser,
        ),
        FileDateTime => record_matrix(
            report,
            project,
            Some(module),
            "FileSystem",
            "FileDateTime",
            None,
            path(),
            host,
            browser,
        ),
        FileLen => record_matrix(
            report,
            project,
            Some(module),
            "FileSystem",
            "FileLen",
            None,
            path(),
            host,
            browser,
        ),
        FileGetAttr => record_matrix(
            report,
            project,
            Some(module),
            "FileSystem",
            "GetAttr",
            None,
            path(),
            host,
            browser,
        ),
        FileSetAttr => record_matrix(
            report,
            project,
            Some(module),
            "FileSystem",
            "SetAttr",
            None,
            path(),
            host,
            browser,
        ),
        FileKill => record_matrix(
            report,
            project,
            Some(module),
            "FileSystem",
            "Kill",
            None,
            path(),
            host,
            browser,
        ),
        FileMkDir => record_matrix(
            report,
            project,
            Some(module),
            "FileSystem",
            "MkDir",
            None,
            path(),
            host,
            browser,
        ),
        FileRmDir => record_matrix(
            report,
            project,
            Some(module),
            "FileSystem",
            "RmDir",
            None,
            path(),
            host,
            browser,
        ),
        FileOpen => record_matrix(
            report,
            project,
            Some(module),
            "Statements",
            "Open / Close / Get / Put",
            Some("Open"),
            path(),
            host,
            browser,
        ),
        FileClose => record_matrix(
            report,
            project,
            Some(module),
            "Statements",
            "Open / Close / Get / Put",
            Some("Close"),
            None,
            host,
            browser,
        ),
        FileGetInto | FileRead => record_matrix(
            report,
            project,
            Some(module),
            "Statements",
            "Open / Close / Get / Put",
            Some("Get"),
            None,
            host,
            browser,
        ),
        FilePut => record_matrix(
            report,
            project,
            Some(module),
            "Statements",
            "Open / Close / Get / Put",
            Some("Put"),
            None,
            host,
            browser,
        ),
        FileLock => record_matrix(
            report,
            project,
            Some(module),
            "Statements",
            "Open / Close / Get / Put",
            Some("Lock"),
            None,
            host,
            browser,
        ),
        FileUnlock => record_matrix(
            report,
            project,
            Some(module),
            "Statements",
            "Open / Close / Get / Put",
            Some("Unlock"),
            None,
            host,
            browser,
        ),
        FileRename => record_matrix(
            report,
            project,
            Some(module),
            "Statements",
            "Name ... As",
            Some("Name"),
            path_pair(),
            host,
            browser,
        ),
        FilePrint => record_matrix(
            report,
            project,
            Some(module),
            "Statements",
            "Print # / Write # / Line Input #",
            Some("Print #"),
            None,
            host,
            browser,
        ),
        FileWrite => record_matrix(
            report,
            project,
            Some(module),
            "Statements",
            "Print # / Write # / Line Input #",
            Some("Write #"),
            None,
            host,
            browser,
        ),
        FileLineInput => record_matrix(
            report,
            project,
            Some(module),
            "Statements",
            "Print # / Write # / Line Input #",
            Some("Line Input #"),
            None,
            host,
            browser,
        ),
        FileInput | FileInputChars => record_matrix(
            report,
            project,
            Some(module),
            "_HiddenModule",
            "Input/$",
            Some("Input #"),
            None,
            host,
            browser,
        ),
        FileInputBytes => record_matrix(
            report,
            project,
            Some(module),
            "_HiddenModule",
            "InputB/$",
            None,
            None,
            host,
            browser,
        ),
        FileWidth | FileWidthFunction => record_matrix(
            report,
            project,
            Some(module),
            "_HiddenModule",
            "Width",
            None,
            None,
            host,
            browser,
        ),
        Now => record_matrix(
            report,
            project,
            Some(module),
            "DateTime",
            "Now",
            None,
            None,
            host,
            browser,
        ),
        DateNow | DateNowText => record_matrix(
            report,
            project,
            Some(module),
            "DateTime",
            "Date/$",
            None,
            None,
            host,
            browser,
        ),
        TimeNow | TimeNowText => record_matrix(
            report,
            project,
            Some(module),
            "DateTime",
            "Time/$",
            None,
            None,
            host,
            browser,
        ),
        Timer => record_matrix(
            report,
            project,
            Some(module),
            "DateTime",
            "Timer",
            None,
            None,
            host,
            browser,
        ),
        Command => record_matrix(
            report,
            project,
            Some(module),
            "Interaction",
            "Command/$",
            None,
            None,
            host,
            browser,
        ),
        Beep => record_matrix(
            report,
            project,
            Some(module),
            "Interaction",
            "Beep",
            None,
            None,
            host,
            browser,
        ),
        MsgBox => record_matrix(
            report,
            project,
            Some(module),
            "Interaction",
            "MsgBox",
            None,
            None,
            host,
            browser,
        ),
        InputBox => record_matrix(
            report,
            project,
            Some(module),
            "Interaction",
            "InputBox",
            None,
            None,
            host,
            browser,
        ),
        IMEStatus => record_matrix(
            report,
            project,
            Some(module),
            "Information",
            "IMEStatus",
            None,
            None,
            host,
            browser,
        ),
        Load => record_matrix(
            report,
            project,
            Some(module),
            "VBEGlobal",
            "Load",
            None,
            None,
            host,
            browser,
        ),
        Unload => record_matrix(
            report,
            project,
            Some(module),
            "VBEGlobal",
            "Unload",
            None,
            None,
            host,
            browser,
        ),
        UserForms => record_matrix(
            report,
            project,
            Some(module),
            "VBEGlobal",
            "UserForms",
            None,
            None,
            host,
            browser,
        ),
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn check_inst(
    report: &mut Report,
    project: &str,
    module: &str,
    program: &CalcProgram,
    library: &calcvba_bundle::Bundle,
    inst: &CalcInst,
    values: &Values,
    host: Host,
    browser: BrowserServices,
) {
    if let Some(call) = builtin_call(program, library, inst) {
        check_builtin(
            report,
            project,
            module,
            call.id(),
            &call.arguments(values),
            host,
            browser,
            program.mac_dialect,
        );
    }
    match inst {
        CalcInst::LoadProcRef { .. } => record_matrix(
            report,
            project,
            Some(module),
            "Language",
            "AddressOf (callbacks)",
            Some("AddressOf"),
            None,
            host,
            browser,
        ),
        CalcInst::Pow { .. } => record_matrix(
            report,
            project,
            Some(module),
            "Runtime",
            "^ operator",
            Some("^"),
            None,
            host,
            browser,
        ),
        CalcInst::AsNew {
            binding: CalcAsNew::ComClass { prog_id },
            ..
        } => {
            let support = com_activation_support(
                false,
                Some(prog_id),
                true,
                host,
                browser,
                program.mac_dialect,
            );
            record(
                report,
                project,
                Some(module),
                "CreateObject",
                FeatureClass::Windows,
                support,
                Some(prog_id.clone()),
                None,
            );
        }
        CalcInst::Assign { value, .. } => check_operand_path(report, project, module, value, host),
        CalcInst::CallNative { args, .. } => {
            for arg in args {
                match arg {
                    CalcCallArg::Operand(op)
                    | CalcCallArg::ByValOverride(op)
                    | CalcCallArg::Named { value: op, .. } => {
                        check_operand_path(report, project, module, op, host);
                    }
                    _ => {}
                }
            }
        }
        CalcInst::CallExtern { args, .. } => {
            for arg in args {
                if let CalcArg::ByVal(op) = arg {
                    check_operand_path(report, project, module, op, host);
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excel_run_target_and_workbook_path_follow_bound_values() {
        use calcvba_bundle::{BundleExport, ProcedureKind, ProjectMemberKind};
        use calcvba_com::TypeLibMemberInvokeKind;
        use calcvba_ir::ids::{BlockId, TempId};
        use calcvba_ir::inst::CalcBlock;
        use calcvba_ir::program::CalcFunc;
        use calcvba_ir::ty::CalcTy;
        use calcvba_ir::value::CalcPlace;
        use calcvba_symbol::portability::EntryStatus;

        let temp = |id| CalcPlace::Temp(TempId(id));
        let text = |value: &str| CalcOperand::Const(CalcConst::Str(value.into()));
        let native = |dst, id, value| CalcInst::CallNative {
            dst,
            callee: CalcNativeCallee::Builtin(id),
            args: vec![CalcCallArg::Operand(value)],
        };
        let member = |dst, recv, name: &str, arg| CalcInst::ComCallLate {
            dst,
            recv: CalcOperand::Use(recv),
            name: name.into(),
            default_member: false,
            invoke_kind: if name == "Run" {
                TypeLibMemberInvokeKind::Method
            } else {
                TypeLibMemberInvokeKind::PropertyGet
            },
            args: arg,
        };
        let func = |name: &str, instrs| CalcFunc {
            lines: Default::default(),
            name: name.into(),
            kind: ProcedureKind::Sub,
            locals: Vec::new(),
            temps: vec![CalcTy::Variant; 6],
            param_count: 0,
            return_local: None,
            blocks: vec![CalcBlock {
                id: BlockId(0),
                instrs,
                fault_target: None,
                terminator: CalcTerminator::Return,
            }],
            entry: BlockId(0),
        };
        let program = CalcProgram {
            unit_name: "Book".into(),
            funcs: vec![
                func(
                    "Main",
                    vec![
                        native(Some(temp(0)), NativeImplId::AppObject, text("Excel.Global")),
                        CalcInst::Concat {
                            dst: temp(1),
                            lhs: text("Module1."),
                            rhs: text("Mail"),
                        },
                        member(
                            None,
                            temp(0),
                            "Run",
                            vec![CalcCallArg::Operand(CalcOperand::Use(temp(1)))],
                        ),
                        member(Some(temp(2)), temp(0), "ThisWorkbook", vec![]),
                        member(Some(temp(3)), temp(2), "Path", vec![]),
                        CalcInst::Concat {
                            dst: temp(4),
                            lhs: CalcOperand::Use(temp(3)),
                            rhs: text(r"\data.csv"),
                        },
                        native(
                            Some(temp(5)),
                            NativeImplId::FileLen,
                            CalcOperand::Use(temp(4)),
                        ),
                    ],
                ),
                func(
                    "Mail",
                    vec![native(
                        Some(temp(0)),
                        NativeImplId::CreateObject,
                        text("Outlook.Application"),
                    )],
                ),
            ],
            exports: vec![BundleExport {
                token: ExportToken::ModuleFunc {
                    module: "Module1".into(),
                    member: "Mail".into(),
                    kind: ProjectMemberKind::Method,
                },
                target: ExportTarget::Proc(1),
            }],
            ..CalcProgram::default()
        };
        let report = check_programs(&[&program], Host::Linux, BrowserServices::default());
        let main = &report.procedures[0];
        assert_eq!(main.status, EntryStatus::MayStop);
        assert!(main.may.iter().any(|effect| {
            effect.feature == "CreateObject"
                && effect.detail.as_deref() == Some("Outlook.Application")
        }));
        assert!(main.must.iter().any(|effect| {
            effect.feature == "FileLen" && effect.detail.as_deref() == Some(r"WorkbookDir\data.csv")
        }));
        assert!(
            !main
                .must
                .iter()
                .any(|effect| effect.verdict == Support::Reject)
        );
    }
}
