//! Static VBA portability analysis. Inspecting a project never resolves or loads
//! native libraries and never executes the workbook.

mod matrix;

use crate::cond_comp::{base_cc_constants_for_target, preprocess};
use crate::manifest::{ModuleKind, ModuleUnit, ProjectReference, SymbolProjectManifest};
use crate::providers::portable_library::{self, Library};
use calcvba_com::platform::portable::BuiltinProgId;
use calcvba_syntax::lexer::tokenize;
use calcvba_syntax::{SyntaxKind as K, SyntaxNode, SyntaxToken, parse};
use serde::Serialize;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Host {
    Windows,
    MacOs,
    Linux,
    Wasi,
    Browser,
}

impl Host {
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "windows" => Self::Windows,
            "macos" => Self::MacOs,
            "linux" => Self::Linux,
            "wasi" => Self::Wasi,
            "browser" => Self::Browser,
            _ => return None,
        })
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Windows => "windows",
            Self::MacOs => "macos",
            Self::Linux => "linux",
            Self::Wasi => "wasi",
            Self::Browser => "browser",
        }
    }

    pub const fn current() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else if cfg!(target_os = "macos") {
            Self::MacOs
        } else if cfg!(target_os = "wasi") {
            Self::Wasi
        } else if cfg!(target_family = "wasm") {
            Self::Browser
        } else {
            Self::Linux
        }
    }
}

/// Select how much host-specific VBA a source project can use.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mode {
    WindowsFaithful,
    Strict,
    Native,
}

impl Mode {
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "windows-faithful" => Self::WindowsFaithful,
            "strict" => Self::Strict,
            "native" => Self::Native,
            _ => return None,
        })
    }

    pub fn for_project(project: &SymbolProjectManifest) -> Self {
        if project.project_kind == crate::manifest::ProjectKind::Host {
            Self::WindowsFaithful
        } else {
            Self::Native
        }
    }

    pub fn check(
        self,
        projects: &[SymbolProjectManifest],
        host: Host,
    ) -> Result<Vec<calcvba_diagnostics::Diagnostic>, Box<calcvba_diagnostics::Diagnostic>> {
        self.check_with_browser_dialogs(projects, host, false)
    }

    /// A browser worker may admit modal dialogs when it has a synchronous reply channel.
    pub fn check_with_browser_dialogs(
        self,
        projects: &[SymbolProjectManifest],
        host: Host,
        browser_dialogs: bool,
    ) -> Result<Vec<calcvba_diagnostics::Diagnostic>, Box<calcvba_diagnostics::Diagnostic>> {
        self.check_with_browser_services(
            projects,
            host,
            BrowserServices {
                dialogs: browser_dialogs,
                ..BrowserServices::default()
            },
        )
    }

    pub fn check_with_browser_services(
        self,
        projects: &[SymbolProjectManifest],
        host: Host,
        browser: BrowserServices,
    ) -> Result<Vec<calcvba_diagnostics::Diagnostic>, Box<calcvba_diagnostics::Diagnostic>> {
        if self != Self::Strict {
            return Ok(Vec::new());
        }

        let report = check_project_inner(projects, host, browser).map_err(|message| {
            Box::new(calcvba_diagnostics::Diagnostic::error(
                "PORT-E-CHECK",
                calcvba_diagnostics::DiagnosticPhase::ProjectLoad,
                message,
            ))
        })?;
        enforce_report(self, report)
    }
}

/// Apply portability mode enforcement to any static or compiled-image [`Report`].
pub fn enforce_report(
    mode: Mode,
    report: Report,
) -> Result<Vec<calcvba_diagnostics::Diagnostic>, Box<calcvba_diagnostics::Diagnostic>> {
    use calcvba_diagnostics::{Diagnostic, DiagnosticPhase, DiagnosticSeverity, DiagnosticSource};
    if mode != Mode::Strict {
        return Ok(Vec::new());
    }
    let host = report.host;
    let mut warnings = Vec::new();
    for finding in report.findings {
        let location = finding.module.unwrap_or(finding.project);
        let mut source = DiagnosticSource::module(location);
        source.line = finding.line.and_then(|line| u32::try_from(line).ok());
        source.column = finding.line.map(|_| 1);

        let feature = match finding.detail {
            Some(detail) => format!("{} ({detail})", finding.feature),
            None => finding.feature,
        };
        let reason = if finding.verdict == Support::Reject {
            Some("the host has no supported implementation")
        } else if finding.class == FeatureClass::Windows {
            Some("strict mode refuses Windows-specific constructs")
        } else if matches!(
            finding.verdict,
            Support::Shim | Support::Replace | Support::Mediated
        ) {
            Some("strict mode requires native or modelled behaviour")
        } else {
            None
        };
        if let Some(reason) = reason {
            return Err(Box::new(
                Diagnostic::error(
                    "PORT-E-UNSUPPORTED",
                    DiagnosticPhase::ProjectLoad,
                    format!("{feature} on {}: {reason}", host.as_str()),
                )
                .with_source(source),
            ));
        }
        if finding.verdict == Support::Host {
            let mut warning = Diagnostic::error(
                "PORT-W-HOST-DEPENDENT",
                DiagnosticPhase::ProjectLoad,
                format!("{feature} on {} depends on host values", host.as_str()),
            )
            .with_source(source);
            warning.severity = DiagnosticSeverity::Warning;
            warnings.push(warning);
        }
    }
    Ok(warnings)
}

/// Map a per-host [`Support`] verdict to its aggregate project [`Verdict`].
pub const fn verdict_for_support(support: Support) -> Verdict {
    match support {
        Support::Native | Support::Model => Verdict::Portable,
        Support::Shim | Support::Replace | Support::Mediated => Verdict::PortableWithShims,
        Support::Host => Verdict::HostDependentValues,
        Support::Reject => Verdict::NeedsWindows,
    }
}

/// Look up a single matrix entry and compute its host support.
pub fn lookup_matrix(
    area: &str,
    name: &str,
    host: Host,
    browser: BrowserServices,
) -> Option<(FeatureClass, Support, &'static str)> {
    let row = matrix::MATRIX
        .iter()
        .find(|row| row.area == area && row.name == name)?;
    Some((row.class, host_support(row, host, browser), row.mac_dialect))
}

fn host_support(row: &Feature, host: Host, browser: BrowserServices) -> Support {
    if host == Host::Browser
        && ((!browser.files
            && (row.area == "FileSystem"
                || row.name == "Environ/$"
                || matches!(
                    row.name,
                    "Open / Close / Get / Put"
                        | "Print # / Write # / Line Input #"
                        | "Name ... As"
                        | "Input/$"
                        | "InputB/$"
                        | "Width"
                )))
            || (!browser.settings
                && matches!(
                    row.name,
                    "DeleteSetting" | "GetAllSettings" | "GetSetting" | "SaveSetting"
                ))
            || (!browser.dialogs && matches!(row.name, "MsgBox" | "InputBox")))
    {
        Support::Reject
    } else {
        row.support[host as usize]
    }
}

/// Classify a `Declare` or native library entry against the host and built-in Win32 shims.
/// A project in VBA for Mac has no Windows libraries on any host.
pub fn declare_support(
    library: &str,
    entry: Option<&str>,
    params: &[(&str, bool)],
    result: Option<&str>,
    ordinal_alias: bool,
    host: Host,
    mac_dialect: bool,
) -> (FeatureClass, Support) {
    let has_shim = !ordinal_alias
        && matches!(host, Host::Linux | Host::MacOs)
        && entry.is_some_and(|entry| {
            calcvba_runtime::win32_declare::Win32Declare::resolve(library, entry, params, result)
                .is_some()
        });
    declare_support_with_shim(library, host, mac_dialect, has_shim, ordinal_alias)
}

fn declare_support_with_shim(
    library: &str,
    host: Host,
    mac_dialect: bool,
    has_shim: bool,
    ordinal_alias: bool,
) -> (FeatureClass, Support) {
    let lib = library.to_ascii_lowercase();
    let stem = lib.strip_suffix(".dll").unwrap_or(&lib);
    if lib.ends_with(".dylib") {
        (
            FeatureClass::Pure,
            if host == Host::MacOs {
                Support::Native
            } else {
                Support::Reject
            },
        )
    } else if lib.ends_with(".so") || lib.contains(".so.") {
        (
            FeatureClass::Shim,
            if host == Host::Linux && !ordinal_alias {
                Support::Native
            } else {
                Support::Reject
            },
        )
    } else {
        let support = if mac_dialect {
            Support::Reject
        } else if host == Host::Windows {
            Support::Native
        } else if has_shim {
            Support::Replace
        } else if matches!(host, Host::Linux | Host::MacOs)
            && !ordinal_alias
            && !library.is_empty()
            && !library.contains(['/', '\\', ':'])
            && (lib.ends_with(".dll") || !lib.contains('.'))
            // Built-in Win32 libraries still need a shim for the particular entry.
            && !matches!(
                stem,
                "advapi32" | "crypt32" | "dbghelp" | "imagehlp" | "kernel32" | "mpr"
                    | "ole32" | "oleaut32" | "shlwapi" | "user32" | "winmm"
            )
        {
            // CalcVBA can resolve a recompiled Linux or Mac library with this logical name.
            // Actual availability depends on the invoking host's configured directories.
            Support::Native
        } else {
            Support::Reject
        };
        (FeatureClass::Windows, support)
    }
}

/// Classify a `CreateObject` / `GetObject` / `As New` COM ProgID activation on `host`.
/// A project in VBA for Mac makes none of these objects on any host.
pub fn com_activation_support(
    is_get_object: bool,
    prog_id: Option<&str>,
    can_activate: bool,
    host: Host,
    browser: BrowserServices,
    mac_dialect: bool,
) -> Support {
    if mac_dialect {
        return Support::Reject;
    }
    if host == Host::Windows {
        return Support::Native;
    }
    let portable = prog_id.is_some_and(|id| is_portable_prog_id(id, is_get_object, host, browser));
    if can_activate && portable {
        Support::Replace
    } else {
        Support::Reject
    }
}

/// Whether a `GetObject` pathname is a class moniker (`GetObject("New:{...}")`), which makes a new
/// object as `CreateObject` does.
pub fn is_class_moniker(path: &str) -> bool {
    path.get(..4)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("new:"))
}

/// Whether `host`, which is not Windows, makes a portable object for `prog_id`.
fn is_portable_prog_id(
    prog_id: &str,
    is_get_object: bool,
    host: Host,
    browser: BrowserServices,
) -> bool {
    match BuiltinProgId::resolve(prog_id) {
        Some(BuiltinProgId::Dictionary) => true,
        Some(BuiltinProgId::RegExp) => !is_get_object,
        Some(
            BuiltinProgId::WshShell
            | BuiltinProgId::ScriptletTypeLib
            | BuiltinProgId::XmlDocument
            | BuiltinProgId::XmlDocument60
            | BuiltinProgId::DotNet(_)
            | BuiltinProgId::DataObject,
        ) => true,
        Some(BuiltinProgId::FileSystemObject | BuiltinProgId::AdoStream) => {
            host != Host::Browser || browser.files
        }
        // A browser names no user or computer.
        Some(BuiltinProgId::WshNetwork) => host != Host::Browser,
        None => false,
    }
}

/// Services supplied by a browser embedding.
#[derive(Clone, Copy, Debug, Default)]
pub struct BrowserServices {
    pub dialogs: bool,
    pub settings: bool,
    pub files: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FeatureClass {
    Pure,
    Locale,
    Shim,
    Host,
    Windows,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Support {
    Native,
    Model,
    Shim,
    Host,
    Replace,
    Mediated,
    Reject,
}

struct Feature {
    area: &'static str,
    name: &'static str,
    class: FeatureClass,
    support: [Support; 5],
    mac_dialect: &'static str,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub enum Verdict {
    #[serde(rename = "portable")]
    Portable,
    #[serde(rename = "host-dependent values")]
    HostDependentValues,
    #[serde(rename = "portable with shims")]
    PortableWithShims,
    #[serde(rename = "needs Windows")]
    NeedsWindows,
}

#[derive(Debug, Serialize)]
pub struct Finding {
    pub project: String,
    pub module: Option<String>,
    pub procedure: Option<String>,
    pub line: Option<usize>,
    pub feature: String,
    pub class: FeatureClass,
    pub verdict: Support,
    pub detail: Option<String>,
    pub mac_dialect: Option<&'static str>,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub schema_version: u32,
    pub host: Host,
    pub analysis_complete: bool,
    pub verdict: Verdict,
    pub findings: Vec<Finding>,
    pub parse_errors: Vec<ParseIssue>,
    pub references: Vec<TypeLibraryFinding>,
    pub effects_complete: bool,
    pub procedures: Vec<ProcedureEffects>,
    /// What the project asks of objects outside it, from the compiled code; empty when
    /// `effects_complete` is false.
    pub outside: Vec<OutsideUse>,
}

impl Report {
    pub fn new(host: Host) -> Self {
        Self {
            schema_version: 1,
            host,
            analysis_complete: true,
            verdict: Verdict::Portable,
            findings: Vec::new(),
            parse_errors: Vec::new(),
            references: Vec::new(),
            effects_complete: false,
            procedures: Vec::new(),
            outside: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryStatus {
    Runs,
    MayStop,
    CannotRun,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct PortabilityEffect {
    pub feature: String,
    pub detail: Option<String>,
    pub verdict: Support,
}

#[derive(Debug, Serialize)]
pub struct ProcedureEffects {
    pub project: String,
    pub module: String,
    pub procedure: String,
    pub status: EntryStatus,
    pub may: Vec<PortabilityEffect>,
    pub must: Vec<PortabilityEffect>,
    pub unknown: bool,
}

/// What a request about an outside object asks, as the record of a run names it
/// (`calcvba_hal::outside::OutsideRequest`).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OutsideRequest {
    /// `New`, `As New` or `CreateObject`.
    Create,
    /// `GetObject`.
    Get,
    /// A library's application object, behind an unqualified member.
    ApplicationObject,
    /// A method or property.
    Call,
    /// `For Each` over the object.
    Enumerate,
    /// `WithEvents`.
    Subscribe,
}

/// The route a request will take.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OutsideRoute {
    /// The declared interface's vtable slot. An object in another process whose proxy is not
    /// the type library's is called through `IDispatch` instead.
    Vtable,
    /// `IDispatch::Invoke`.
    Dispatch,
    /// The platform's COM: a registered class, a running object or a moniker.
    SystemCom,
    /// A portable class CalcVBA implements.
    PortableClass,
}

/// One argument of a call, as the source passes it.
#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OutsideArgument {
    Value,
    ByRef,
    Omitted,
    Named(String),
}

/// A place in the source that makes a request.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct OutsideSite {
    pub module: String,
    /// `None` for an `As New` field of a class.
    pub procedure: Option<String>,
    pub line: Option<u32>,
    /// Whether the procedure has an `On Error` statement.
    pub handles_errors: bool,
}

/// One request a project makes of an object outside it: how the compiler bound it, the route it
/// will take on the report's host, and the error to expect when the host cannot answer it. An
/// embedding host that serves some of these interfaces itself removes them by `iid`.
#[derive(Clone, Debug, Serialize)]
pub struct OutsideUse {
    pub project: String,
    pub request: OutsideRequest,
    /// The interface or source interface of an early-bound request; the ProgID of the object of
    /// a late-bound one, where the code shows it. `None` when only a run can tell, also for a
    /// late-bound call that may turn out to reach a class of the project.
    pub class: Option<String>,
    pub iid: Option<String>,
    pub member: Option<String>,
    /// `method`, `get`, `let` or `set`.
    pub kind: Option<&'static str>,
    /// Whether a type library binds the request. `None` for `For Each`, which has one form.
    pub early: Option<bool>,
    pub arguments: Vec<OutsideArgument>,
    /// `None` when the request is refused before any route, or when only a run can tell.
    pub route: Option<OutsideRoute>,
    /// `None` when only a run can tell.
    pub support: Option<Support>,
    /// The number of the error to expect.
    pub error: Option<i32>,
    /// Why, when it is not plain.
    pub reason: Option<String>,
    pub sites: Vec<OutsideSite>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TypeLibraryState {
    Implemented,
    TypesOnly,
    Unknown,
}

#[derive(Debug, Serialize)]
pub struct TypeLibraryFinding {
    pub project: String,
    pub name: String,
    pub guid: Option<String>,
    pub state: TypeLibraryState,
}

#[derive(Debug, Serialize)]
pub struct ParseIssue {
    pub project: String,
    pub module: String,
    pub line: usize,
    pub message: String,
}

/// MSForms 2.0 library GUIDs as `VBProject.References` stores them (`corpus-vba-census.md`
/// lists both under the name MSForms).
const MSFORMS_LIBRARIES: [&str; 2] = [
    "0d452ee1-e08f-101a-852e-02608c4d0bb4",
    "92c78480-a79f-11d0-8adf-00a0c91110eb",
];

/// Library GUIDs (`corpus-vba-census.md`) of type libraries Windows or Office install: VBIDE,
/// RefEdit, MSXML2, ADODB (6.1, 6.0, 2.8), WinHttp, MSHTML, IWshRuntimeLibrary, SHDocVw.
const WINDOWS_LIBRARIES: [&str; 10] = [
    "0002e157-0000-0000-c000-000000000046",
    "00024517-0000-0000-c000-000000000046",
    "f5078f18-c551-11d3-89b9-0000f81fe221",
    "b691e011-1797-432e-907a-4d8c69339129",
    "2a75196c-d9eb-4129-b803-931327f72d5c",
    "ef53050b-882e-4776-b643-eda472e8e3f2",
    "662901fc-6951-4854-9eb2-d9a2570f2b2e",
    "3050f1c5-98b5-11cf-bb82-00aa00bdce0b",
    "f935dc20-1cf0-11d0-adb9-00c04fd58a0b",
    "eab22ac0-30c1-11cf-a7eb-0000c05bae0b",
];

pub fn check_project(projects: &[SymbolProjectManifest], host: Host) -> Result<Report, String> {
    check_project_inner(projects, host, BrowserServices::default())
}

fn check_project_inner(
    projects: &[SymbolProjectManifest],
    host: Host,
    browser: BrowserServices,
) -> Result<Report, String> {
    let mut report = Report::new(host);
    for project in projects {
        let constants = base_cc_constants_for_target(
            &project.conditional_constants,
            project.conditional_compilation_target,
        );
        let prepared = project
            .modules
            .iter()
            .map(|module| {
                let source = preprocess(&module.source, &constants).map_err(|error| {
                    format!("{}.{}: {error}", project.project_name, module.module_name)
                })?;
                let tree = parse(&source);
                Ok((module, tree))
            })
            .collect::<Result<Vec<_>, String>>()?;

        let mut project_names = HashSet::new();
        let mut project_consts = HashMap::new();
        for (module, tree) in &prepared {
            project_names.insert(crate::model::fold_identifier(&module.module_name));
            if !module.attributes.vb_name.is_empty() {
                project_names.insert(crate::model::fold_identifier(&module.attributes.vb_name));
            }
            collect_public_exports(
                module,
                tree.syntax(),
                false,
                &mut project_names,
                &mut project_consts,
            );
        }
        collect_referenced_project_exports(
            project,
            projects,
            &mut project_names,
            &mut project_consts,
        )?;

        for (module, tree) in &prepared {
            let mut scanner = Scanner::new(&mut report, project, Some(module), browser);
            for error in tree.errors() {
                let line = scanner.line(error.offset);
                scanner.report.parse_errors.push(ParseIssue {
                    project: project.project_name.clone(),
                    module: module.module_name.clone(),
                    line,
                    message: error.message.clone(),
                });
            }
            if module.module_kind == ModuleKind::Form {
                scanner.matrix("VBEGlobal", "UserForms", None, None);
            }
            let mut names = project_names.clone();
            let mut consts = project_consts.clone();
            for node in tree.syntax().child_nodes() {
                collect_declarations(node, &mut names);
                collect_string_consts(node, &mut consts);
            }
            scanner.scan_directives(&module.source);
            scanner.walk(tree.syntax(), None, &names, &consts);
        }

        let mut scanner = Scanner::new(&mut report, project, None, browser);
        for reference in &project.references {
            match reference {
                ProjectReference::TypeLibrary {
                    name,
                    guid,
                    version_major,
                    ..
                } => {
                    let detail = Some(
                        guid.as_ref()
                            .map_or_else(|| name.clone(), |guid| format!("{name} ({guid})")),
                    );
                    let normalized_guid = guid.as_deref().unwrap_or("").trim_matches(['{', '}']);
                    let (class, support, state) = if normalized_guid
                        .eq_ignore_ascii_case("000204ef-0000-0000-c000-000000000046")
                    {
                        (
                            FeatureClass::Pure,
                            Support::Native,
                            TypeLibraryState::Implemented,
                        )
                    } else if [
                        "00020813-0000-0000-c000-000000000046",
                        "00020430-0000-0000-c000-000000000046",
                        "2df8d04c-5bfa-101b-bde5-00aa0044de52",
                    ]
                    .iter()
                    .any(|id| normalized_guid.eq_ignore_ascii_case(id))
                    {
                        (
                            FeatureClass::Host,
                            Support::Host,
                            TypeLibraryState::Implemented,
                        )
                    } else if MSFORMS_LIBRARIES
                        .iter()
                        .any(|id| normalized_guid.eq_ignore_ascii_case(id))
                    {
                        // The UserForms library: whoever supplies forms supplies it.
                        let support =
                            lookup_matrix("VBEGlobal", "UserForms", scanner.report.host, browser)
                                .map_or(Support::Reject, |(_, support, _)| support);
                        let state = if support == Support::Reject {
                            TypeLibraryState::Unknown
                        } else {
                            TypeLibraryState::Implemented
                        };
                        (FeatureClass::Host, support, state)
                    } else if scanner.mac_dialect {
                        // A Mac has no COM classes for a library to describe.
                        (
                            FeatureClass::Windows,
                            Support::Reject,
                            TypeLibraryState::Unknown,
                        )
                    } else if let Some(library) =
                        portable_library::find(name, guid.as_deref(), *version_major)
                    {
                        let windows = scanner.report.host == Host::Windows;
                        let served = windows
                            || reference_uses_portable_classes(
                                library,
                                name,
                                scanner.report.host != Host::Browser || browser.files,
                                &prepared,
                                &project_names,
                            );
                        let (support, state) = match (windows, served) {
                            (true, _) => (Support::Native, TypeLibraryState::Implemented),
                            (_, true) => (Support::Replace, TypeLibraryState::Implemented),
                            _ => (Support::Reject, TypeLibraryState::Unknown),
                        };
                        (FeatureClass::Windows, support, state)
                    } else if normalized_guid.eq_ignore_ascii_case(
                        crate::providers::vba_library::VBSCRIPT_REGEXP_LIBRARY,
                    ) {
                        // The registered library on Windows, the engine's RegExp elsewhere.
                        let support = if scanner.report.host == Host::Windows {
                            Support::Native
                        } else {
                            Support::Replace
                        };
                        (
                            FeatureClass::Windows,
                            support,
                            TypeLibraryState::Implemented,
                        )
                    } else if scanner.report.host == Host::Windows
                        && WINDOWS_LIBRARIES
                            .iter()
                            .any(|id| normalized_guid.eq_ignore_ascii_case(id))
                    {
                        // Installed with Windows or Office: the registered library, as in Excel.
                        (
                            FeatureClass::Windows,
                            Support::Native,
                            TypeLibraryState::Implemented,
                        )
                    } else {
                        (
                            FeatureClass::Windows,
                            Support::Reject,
                            TypeLibraryState::Unknown,
                        )
                    };
                    scanner.report.references.push(TypeLibraryFinding {
                        project: project.project_name.clone(),
                        name: name.clone(),
                        guid: guid.clone(),
                        state,
                    });
                    scanner.record("Early-bound reference", None, class, support, detail, None);
                }
                ProjectReference::Native { name, path } => {
                    let library = path.as_deref().unwrap_or(name);
                    scanner.declare(None, library, None, None);
                }
                ProjectReference::HostInjected {
                    referenced_project_name,
                } => scanner.record(
                    "Early-bound reference",
                    None,
                    FeatureClass::Host,
                    Support::Host,
                    Some(referenced_project_name.clone()),
                    None,
                ),
                ProjectReference::ExcelSolver => scanner.record(
                    "Early-bound reference",
                    None,
                    FeatureClass::Host,
                    Support::Host,
                    Some("Solver".into()),
                    None,
                ),
                ProjectReference::Project {
                    referenced_project_name,
                } => scanner.record(
                    "Early-bound reference",
                    None,
                    FeatureClass::Pure,
                    Support::Native,
                    Some(referenced_project_name.clone()),
                    None,
                ),
            }
        }
    }
    report.analysis_complete = report.parse_errors.is_empty();
    Ok(report)
}

pub fn check_source(name: &str, source: &str, host: Host) -> Result<Report, String> {
    check_project(&[source_manifest(name, source)], host)
}

pub fn source_manifest(name: &str, source: &str) -> SymbolProjectManifest {
    use crate::manifest as sym;
    SymbolProjectManifest {
        project_name: name.into(),
        project_kind: sym::ProjectKind::Source,
        modules: vec![ModuleUnit {
            module_name: name.into(),
            module_kind: ModuleKind::Procedural,
            attributes: sym::ModuleAttributes::named(name),
            source: source.into(),
        }],
        references: Vec::new(),
        reference_projects: Vec::new(),
        conditional_constants: Default::default(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    }
}

/// Whether `project` is written in VBA for Mac.
pub fn is_mac_dialect(project: &SymbolProjectManifest) -> bool {
    project.conditional_compilation_target.host == crate::cond_comp::ConditionalCompilationHost::Mac
}

struct Scanner<'a> {
    report: &'a mut Report,
    project: &'a str,
    module: Option<&'a str>,
    line_starts: Vec<usize>,
    browser: BrowserServices,
    mac_dialect: bool,
}

impl<'a> Scanner<'a> {
    fn new(
        report: &'a mut Report,
        project: &'a SymbolProjectManifest,
        module: Option<&'a ModuleUnit>,
        browser: BrowserServices,
    ) -> Self {
        let mut line_starts = vec![0];
        if let Some(module) = module {
            let mut offset = 0;
            for (kind, text) in tokenize(&module.source) {
                offset += text.len();
                if matches!(kind, K::Newline | K::LineContinuation) {
                    line_starts.push(offset);
                }
            }
        }
        Self {
            report,
            project: &project.project_name,
            module: module.map(|m| m.module_name.as_str()),
            line_starts,
            browser,
            mac_dialect: is_mac_dialect(project),
        }
    }

    fn line(&self, offset: u32) -> usize {
        self.line_starts
            .partition_point(|start| *start <= offset as usize)
    }

    fn record(
        &mut self,
        feature: &str,
        offset: Option<u32>,
        class: FeatureClass,
        support: Support,
        detail: Option<String>,
        mac_dialect: Option<&'static str>,
    ) {
        self.report.verdict = self.report.verdict.max(verdict_for_support(support));
        self.report.findings.push(Finding {
            project: self.project.into(),
            module: self.module.map(str::to_owned),
            procedure: None,
            line: offset.map(|offset| self.line(offset)),
            feature: feature.into(),
            class,
            verdict: support,
            detail,
            mac_dialect,
        });
    }

    fn matrix(&mut self, area: &str, name: &str, offset: Option<u32>, label: Option<&str>) {
        if let Some(row) = matrix::MATRIX
            .iter()
            .find(|row| row.area == area && row.name == name)
        {
            self.record(
                label.unwrap_or(row.name),
                offset,
                row.class,
                self.support(row),
                None,
                Some(row.mac_dialect),
            );
        }
    }

    fn support(&self, row: &Feature) -> Support {
        host_support(row, self.report.host, self.browser)
    }

    fn declare(
        &mut self,
        offset: Option<u32>,
        library: &str,
        entry: Option<&str>,
        node: Option<SyntaxNode<'_>>,
    ) {
        let ordinal_alias = entry.is_some_and(|entry| entry.starts_with('#'));
        let has_shim = !ordinal_alias
            && matches!(self.report.host, Host::Linux | Host::MacOs)
            && entry
                .zip(node)
                .is_some_and(|(entry, node)| has_win32_shim(library, entry, node));
        let (class, support) = declare_support_with_shim(
            library,
            self.report.host,
            self.mac_dialect,
            has_shim,
            ordinal_alias,
        );
        let detail = match entry {
            Some(entry) => format!("{library}!{entry}"),
            None => library.to_owned(),
        };
        let label = if node.is_some() {
            "Declare"
        } else {
            "Native reference"
        };
        self.record(label, offset, class, support, Some(detail), None);
    }

    fn scan_directives(&mut self, source: &str) {
        for (line, offset) in self.line_starts.clone().into_iter().enumerate() {
            let end = self
                .line_starts
                .get(line + 1)
                .copied()
                .unwrap_or(source.len());
            let text = source[offset..end].trim_start().to_ascii_lowercase();
            if text.starts_with("#if ") || text.starts_with("#elseif ") {
                self.matrix(
                    "Language",
                    "#If Win64 / Win32 / Mac / VBA7",
                    Some(offset as u32),
                    Some("#If"),
                );
            }
        }
    }

    fn walk(
        &mut self,
        node: SyntaxNode<'_>,
        parent: Option<SyntaxNode<'_>>,
        names: &HashSet<String>,
        consts: &HashMap<String, String>,
    ) {
        let first_finding = self.report.findings.len();
        let offset = node.first_token().map(|t| t.offset);
        let statement = match node.kind() {
            K::OpenStmt => Some(("Open / Close / Get / Put", "Open")),
            K::CloseStmt => Some(("Open / Close / Get / Put", "Close")),
            K::GetStmt => Some(("Open / Close / Get / Put", "Get")),
            K::PutStmt => Some(("Open / Close / Get / Put", "Put")),
            K::LockStmt => {
                let is_unlock = node
                    .first_significant_token()
                    .is_some_and(|token| token.text.eq_ignore_ascii_case("unlock"));
                Some((
                    "Open / Close / Get / Put",
                    if is_unlock { "Unlock" } else { "Lock" },
                ))
            }
            K::PrintStmt => Some(("Print # / Write # / Line Input #", "Print #")),
            K::WriteStmt => Some(("Print # / Write # / Line Input #", "Write #")),
            K::LineInputStmt => Some(("Print # / Write # / Line Input #", "Line Input #")),
            K::NameStmt => Some(("Name ... As", "Name")),
            K::OptionStmt
                if node
                    .text()
                    .split_whitespace()
                    .any(|word| word.eq_ignore_ascii_case("text")) =>
            {
                Some(("Option Compare Text, Like", "Option Compare Text"))
            }
            _ => None,
        };
        if let Some((matrix, label)) = statement {
            self.matrix("Statements", matrix, offset, Some(label));
        }
        match node.kind() {
            K::DeclareStmt => {
                let library = node.child_node(K::LibClause).and_then(clause_string);
                let alias = node.child_node(K::AliasClause).and_then(clause_string);
                let name = node.proc_name_token();
                self.declare(
                    offset,
                    library.as_deref().unwrap_or("<unknown>"),
                    alias.as_deref().or(name.map(|t| t.text)),
                    Some(node),
                );
            }
            K::AddressOfExpr => self.matrix(
                "Language",
                "AddressOf (callbacks)",
                offset,
                Some("AddressOf"),
            ),
            K::TypeRef if node.text().trim().eq_ignore_ascii_case("LongPtr") => self.matrix(
                "Language",
                "LongPtr / pointer width",
                offset,
                Some("LongPtr"),
            ),
            K::BinaryExpr => match node.binary_op_token().map(|t| t.kind) {
                Some(K::Caret) => self.matrix("Runtime", "^ operator", offset, Some("^")),
                Some(K::KwLike) => self.matrix(
                    "Statements",
                    "Option Compare Text, Like",
                    offset,
                    Some("Like"),
                ),
                _ => {}
            },
            K::LiteralExpr => {
                if let Some(path) = node.literal_token().and_then(string_literal)
                    && looks_like_windows_path(&path)
                {
                    let support = if self.report.host == Host::Windows {
                        Support::Native
                    } else {
                        Support::Shim
                    };
                    self.record(
                        "Windows path",
                        offset,
                        FeatureClass::Shim,
                        support,
                        Some(path),
                        None,
                    );
                }
            }
            K::IdentExpr | K::MemberExpr => self.library_use(node, parent, names, consts),
            K::ErrorStmt => self.matrix("Conversion", "Error/$", offset, Some("Error")),
            K::InputStmt => self.matrix("_HiddenModule", "Input/$", offset, Some("Input #")),
            K::SeekStmt => self.matrix("FileSystem", "Seek", offset, None),
            K::WidthStmt => self.matrix("_HiddenModule", "Width", offset, None),
            _ => {}
        }

        let scoped_names;
        let scoped_consts;
        let (names, consts) =
            if matches!(node.kind(), K::SubDecl | K::FunctionDecl | K::PropertyDecl) {
                let mut local_names = names.clone();
                let mut local_consts = consts.clone();
                for parameter in node.param_list().into_iter().flat_map(|list| list.params()) {
                    if let Some(name) = parameter.declarator_name() {
                        let folded = crate::model::fold_identifier(name.text);
                        local_consts.remove(&folded);
                        local_names.insert(folded);
                    }
                }
                if let Some(body) = node.body_block() {
                    collect_locals(body, &mut local_names, &mut local_consts);
                }
                scoped_names = local_names;
                scoped_consts = local_consts;
                (&scoped_names, &scoped_consts)
            } else {
                (names, consts)
            };
        for child in node.child_nodes() {
            self.walk(child, Some(node), names, consts);
        }
        if matches!(node.kind(), K::SubDecl | K::FunctionDecl | K::PropertyDecl)
            && let Some(name) = node.proc_name_token()
        {
            for finding in &mut self.report.findings[first_finding..] {
                finding.procedure = Some(name.text.into());
            }
        }
    }

    fn library_use(
        &mut self,
        node: SyntaxNode<'_>,
        parent: Option<SyntaxNode<'_>>,
        names: &HashSet<String>,
        consts: &HashMap<String, String>,
    ) {
        let (token, qualifier) = if node.kind() == K::MemberExpr {
            let Some(receiver) = node
                .member_receiver()
                .and_then(|receiver| library_qualifier(receiver, names))
            else {
                return;
            };
            (node.member_name_token(), Some(receiver))
        } else {
            if parent.is_some_and(|parent| {
                parent.kind() == K::MemberExpr && !node.text().trim().eq_ignore_ascii_case("Err")
            }) {
                return;
            }
            (node.ident_name_token(), None)
        };
        let Some(token) = token else { return };
        let name = token.text.trim_matches(['[', ']']);
        if qualifier.is_none() && names.contains(&crate::model::fold_identifier(name)) {
            return;
        }
        let Some(row) = matrix::MATRIX.iter().find(|row| {
            row.name.trim_end_matches("/$").eq_ignore_ascii_case(name)
                && match qualifier.as_deref() {
                    Some("vba") | None => global_area(row.area),
                    Some(area) => row.area.eq_ignore_ascii_case(area),
                }
        }) else {
            return;
        };

        let mut support = self.support(row);
        let mut detail = None;
        if matches!(row.name, "CreateObject" | "GetObject") {
            let args = parent.and_then(|parent| match parent.kind() {
                K::IndexExpr => parent.index_arg_list(),
                K::CallExpr => parent.child_node(K::ArgList),
                K::CallStmt => parent.call_arg_list(),
                _ => None,
            });
            let args = args.map(|args| args.arg_items()).unwrap_or_default();
            let get_object = row.name == "GetObject";
            let moniker = get_object
                .then(|| string_argument(&args, 0, "PathName", consts))
                .flatten()
                .filter(|path| is_class_moniker(path));
            let is_moniker = moniker.is_some();
            let prog_id = moniker
                .or_else(|| string_argument(&args, usize::from(get_object), "Class", consts));
            let can_activate = if is_moniker {
                true
            } else if row.name == "CreateObject" {
                match argument_item(&args, 1, "ServerName") {
                    None | Some(calcvba_syntax::red::ArgItem::Omitted) => true,
                    Some(server) => arg_string(server, consts).as_deref() == Some(""),
                }
            } else {
                string_argument(&args, 0, "PathName", consts).as_deref() == Some("")
            };
            let portable = prog_id.as_deref().is_some_and(|id| {
                is_portable_prog_id(
                    id,
                    get_object && !is_moniker,
                    self.report.host,
                    self.browser,
                )
            });
            if self.mac_dialect || (support == Support::Replace && !(can_activate && portable)) {
                support = Support::Reject;
            }
            detail = Some(prog_id.unwrap_or_else(|| "dynamic or omitted ProgID".into()));
        }
        self.record(
            row.name.trim_end_matches("/$"),
            Some(token.offset),
            row.class,
            support,
            detail,
            Some(row.mac_dialect),
        );
    }
}

fn has_win32_shim(library: &str, entry: &str, node: SyntaxNode<'_>) -> bool {
    use crate::scanner::parameter_has_modifier;
    use calcvba_runtime::win32_declare::Win32Declare;

    // A record or object type binds as a ByRef `Any`, as the compiled Declare does.
    fn abi_type(node: SyntaxNode<'_>) -> &'static str {
        let text = node.text();
        let text = text.trim();
        [
            "Any", "Byte", "Boolean", "Integer", "Long", "LongLong", "LongPtr", "Single", "Double",
            "Currency", "Date", "String", "Variant",
        ]
        .into_iter()
        .find(|name| name.eq_ignore_ascii_case(text))
        .unwrap_or(if text.is_empty() { "" } else { "Any" })
    }

    let mut params = Vec::new();
    for param in node.param_list().into_iter().flat_map(|list| list.params()) {
        if param.array_bounds().is_some()
            || parameter_has_modifier(param, K::KwOptional)
            || parameter_has_modifier(param, K::KwParamArray)
        {
            return false;
        }
        let ty = param.child_node(K::TypeRef).map_or("", abi_type);
        params.push((ty, !parameter_has_modifier(param, K::KwByVal)));
    }
    let result = node
        .child_tokens()
        .iter()
        .any(|token| token.kind == K::KwFunction)
        .then(|| node.return_type().map_or("", abi_type));
    Win32Declare::resolve(library, entry, &params, result).is_some()
}

fn global_area(area: &str) -> bool {
    matches!(
        area,
        "_HiddenModule"
            | "Conversion"
            | "DateTime"
            | "FileSystem"
            | "Financial"
            | "Information"
            | "Interaction"
            | "Math"
            | "Strings"
            | "VBEGlobal"
    )
}

fn library_qualifier(node: SyntaxNode<'_>, names: &HashSet<String>) -> Option<String> {
    let name = match node.kind() {
        K::IdentExpr => {
            let raw = node.ident_name_token()?.text.trim_matches(['[', ']']);
            let folded = crate::model::fold_identifier(raw);
            if names.contains(&folded) {
                return None;
            }
            folded
        }
        K::MemberExpr
            if node
                .member_receiver()
                .and_then(|receiver| library_qualifier(receiver, names))
                .as_deref()
                == Some("vba") =>
        {
            node.member_name_token()?
                .text
                .trim_matches(['[', ']'])
                .to_ascii_lowercase()
        }
        _ => return None,
    };
    Some(if name == "err" {
        "errobject".into()
    } else {
        name
    })
}

fn procedure_name(node: SyntaxNode<'_>) -> Option<SyntaxToken<'_>> {
    if matches!(
        node.kind(),
        K::SubDecl | K::FunctionDecl | K::PropertyDecl | K::DeclareStmt
    ) {
        node.proc_name_token()
    } else {
        None
    }
}

fn add_name(names: &mut HashSet<String>, name: Option<SyntaxToken<'_>>) {
    if let Some(name) = name {
        names.insert(crate::model::fold_identifier(
            name.text.trim_matches(['[', ']']),
        ));
    }
}

fn is_private_decl(node: SyntaxNode<'_>) -> bool {
    node.child_tokens().iter().any(|t| t.kind == K::KwPrivate)
}

fn is_friend_decl(node: SyntaxNode<'_>) -> bool {
    node.child_tokens().iter().any(|t| t.kind == K::KwFriend)
}

fn is_explicit_public_decl(node: SyntaxNode<'_>) -> bool {
    node.child_tokens()
        .iter()
        .any(|t| matches!(t.kind, K::KwPublic | K::KwGlobal))
}

fn has_option_private_module(syntax: SyntaxNode<'_>) -> bool {
    syntax.child_nodes().into_iter().any(|node| {
        node.kind() == K::OptionStmt
            && node
                .text()
                .split_whitespace()
                .any(|word| word.eq_ignore_ascii_case("private"))
    })
}

fn source_has_global_namespace(syntax: SyntaxNode<'_>) -> bool {
    syntax.child_nodes().into_iter().any(|node| {
        node.kind() == K::AttributeStmt
            && node
                .text()
                .to_ascii_lowercase()
                .contains("vb_globalnamespace")
            && node.text().to_ascii_lowercase().contains("true")
    })
}

fn collect_public_exports(
    module: &ModuleUnit,
    syntax: SyntaxNode<'_>,
    cross_project: bool,
    names: &mut HashSet<String>,
    consts: &mut HashMap<String, String>,
) {
    let exposes_unqualified = module.module_kind == ModuleKind::Procedural
        || module.attributes.vb_global_namespace
        || source_has_global_namespace(syntax);
    if !exposes_unqualified {
        return;
    }
    if cross_project
        && (module.attributes.option_private_module || has_option_private_module(syntax))
    {
        return;
    }
    for node in syntax.child_nodes() {
        if is_private_decl(node) || (cross_project && is_friend_decl(node)) {
            continue;
        }
        match node.kind() {
            K::SubDecl | K::FunctionDecl | K::PropertyDecl | K::DeclareStmt => {
                add_name(names, procedure_name(node));
            }
            K::DimStmt | K::ConstStmt if is_explicit_public_decl(node) => {
                for decl in node.declarators() {
                    add_name(names, decl.declarator_name());
                }
                if node.kind() == K::ConstStmt {
                    collect_string_consts(node, consts);
                }
            }
            K::EnumBlock => {
                add_name(names, node.name_token());
                for member in node.enum_members() {
                    add_name(names, member.declarator_name());
                }
            }
            K::TypeBlock => {
                add_name(names, node.name_token());
            }
            _ => {}
        }
    }
}

fn collect_referenced_project_exports(
    project: &SymbolProjectManifest,
    projects: &[SymbolProjectManifest],
    names: &mut HashSet<String>,
    consts: &mut HashMap<String, String>,
) -> Result<(), String> {
    for reference in &project.references {
        let ProjectReference::Project {
            referenced_project_name,
        } = reference
        else {
            continue;
        };
        if let Some(target_project) = projects.iter().find(|other| {
            other
                .project_name
                .eq_ignore_ascii_case(referenced_project_name)
        }) {
            let constants = base_cc_constants_for_target(
                &target_project.conditional_constants,
                target_project.conditional_compilation_target,
            );
            for module in &target_project.modules {
                let source = preprocess(&module.source, &constants).map_err(|error| {
                    format!(
                        "{}.{}: {error}",
                        target_project.project_name, module.module_name
                    )
                })?;
                let tree = parse(&source);
                collect_public_exports(module, tree.syntax(), true, names, consts);
            }
        } else if let Some(ref_project) = project.reference_projects.iter().find(|other| {
            other
                .project_name
                .eq_ignore_ascii_case(referenced_project_name)
        }) {
            let target = ref_project
                .conditional_compilation_target
                .unwrap_or(project.conditional_compilation_target);
            let constants = base_cc_constants_for_target(&Default::default(), target);
            for module in &ref_project.modules {
                let source = preprocess(&module.source, &constants).map_err(|error| {
                    format!(
                        "{}.{}: {error}",
                        ref_project.project_name, module.module_name
                    )
                })?;
                let tree = parse(&source);
                collect_public_exports(module, tree.syntax(), true, names, consts);
            }
        }
    }
    Ok(())
}

fn collect_declarations(node: SyntaxNode<'_>, names: &mut HashSet<String>) {
    add_name(names, procedure_name(node));
    for decl in node.declarators() {
        add_name(names, decl.declarator_name());
    }
    match node.kind() {
        K::EnumBlock => {
            add_name(names, node.name_token());
            for member in node.enum_members() {
                add_name(names, member.declarator_name());
            }
        }
        K::TypeBlock | K::EventDecl => {
            add_name(names, node.name_token());
        }
        _ => {}
    }
}

fn collect_string_consts(node: SyntaxNode<'_>, consts: &mut HashMap<String, String>) {
    if node.kind() != K::ConstStmt {
        return;
    }
    for decl in node.declarators() {
        let Some(name) = decl.declarator_name() else {
            continue;
        };
        let folded = crate::model::fold_identifier(name.text.trim_matches(['[', ']']));
        if let Some(value) = decl
            .expr_children()
            .into_iter()
            .next()
            .and_then(|expr| expr_string(expr, consts))
        {
            consts.insert(folded, value);
        }
    }
}

fn collect_locals(
    node: SyntaxNode<'_>,
    names: &mut HashSet<String>,
    consts: &mut HashMap<String, String>,
) {
    if node.kind() == K::DimStmt {
        for decl in node.declarators() {
            if let Some(name) = decl.declarator_name() {
                consts.remove(&crate::model::fold_identifier(
                    name.text.trim_matches(['[', ']']),
                ));
            }
        }
    }
    collect_declarations(node, names);
    collect_string_consts(node, consts);
    for child in node.child_nodes() {
        collect_locals(child, names, consts);
    }
}

/// Whether every class of `library` a project names through its reference `qualifier` is one the
/// engine serves on a host that has the portable classes when `host_serves_classes`
/// (`providers::portable_library`). The provider still declares the members the engine refuses,
/// for the editor.
fn reference_uses_portable_classes(
    library: &Library,
    qualifier: &str,
    host_serves_classes: bool,
    prepared: &[(&ModuleUnit, calcvba_syntax::Parse)],
    project_names: &HashSet<String>,
) -> bool {
    let serves_type = |raw: &str| {
        let name = raw.trim();
        let name = match name.split_once(char::is_whitespace) {
            Some((new, class)) if new.eq_ignore_ascii_case("new") => class.trim(),
            _ => name,
        };
        match name.split_once('.') {
            Some((named, class)) if named.eq_ignore_ascii_case(qualifier) => {
                library.serves_type(class, host_serves_classes)
            }
            Some(_) => true,
            None => {
                project_names.contains(&crate::model::fold_identifier(name))
                    || !library.refuses_type(name, host_serves_classes)
            }
        }
    };
    let serves_member = |node: SyntaxNode<'_>| {
        node.member_name_token().is_none_or(|token| {
            let name = crate::model::fold_identifier(token.text.trim_matches(['[', ']']));
            project_names.contains(&name) || !library.refuses_member(&name)
        })
    };
    let mut pending: Vec<_> = prepared.iter().map(|(_, tree)| tree.syntax()).collect();
    while let Some(node) = pending.pop() {
        let served = match node.kind() {
            K::TypeRef | K::NewExpr => serves_type(&node.text()),
            K::MemberExpr => serves_member(node),
            _ => true,
        };
        if !served {
            return false;
        }
        pending.extend(node.child_nodes());
    }
    true
}

fn string_literal(token: SyntaxToken<'_>) -> Option<String> {
    if token.kind != K::StringLiteral {
        return None;
    }
    Some(
        token
            .text
            .strip_prefix('"')?
            .strip_suffix('"')?
            .replace("\"\"", "\""),
    )
}

fn clause_string(node: SyntaxNode<'_>) -> Option<String> {
    node.child_tokens().into_iter().find_map(string_literal)
}

fn argument_item<'a>(
    args: &'a [calcvba_syntax::red::ArgItem<'a>],
    position: usize,
    parameter: &str,
) -> Option<&'a calcvba_syntax::red::ArgItem<'a>> {
    use calcvba_syntax::red::ArgItem;
    args.iter()
        .find(|arg| {
            matches!(arg, ArgItem::Named { name, .. }
            if name.text.eq_ignore_ascii_case(parameter))
        })
        .or_else(|| {
            args.get(position)
                .filter(|arg| matches!(arg, ArgItem::Positional(..) | ArgItem::Omitted))
        })
}

fn string_argument(
    args: &[calcvba_syntax::red::ArgItem<'_>],
    position: usize,
    parameter: &str,
    consts: &HashMap<String, String>,
) -> Option<String> {
    argument_item(args, position, parameter).and_then(|arg| arg_string(arg, consts))
}

fn expr_string(mut node: SyntaxNode<'_>, consts: &HashMap<String, String>) -> Option<String> {
    while node.kind() == K::ParenExpr {
        node = node.expr_children().into_iter().next()?;
    }
    match node.kind() {
        K::LiteralExpr => node.literal_token().and_then(string_literal),
        K::IdentExpr => {
            let name = node.ident_name_token()?.text.trim_matches(['[', ']']);
            consts.get(&crate::model::fold_identifier(name)).cloned()
        }
        _ => None,
    }
}

fn arg_string(
    arg: &calcvba_syntax::red::ArgItem<'_>,
    consts: &HashMap<String, String>,
) -> Option<String> {
    use calcvba_syntax::red::ArgItem;
    let value = match arg {
        ArgItem::Positional(value, _) | ArgItem::Named { value, .. } => value,
        ArgItem::Omitted => return None,
    };
    expr_string(*value, consts)
}

pub fn looks_like_windows_path(text: &str) -> bool {
    let bytes = text.as_bytes();
    text.starts_with("\\\\")
        || matches!(bytes, [drive, b':', b'\\' | b'/', ..] if drive.is_ascii_alphabetic())
        || (!text.chars().any(char::is_control)
            && text
                .split_once('\\')
                .is_some_and(|(head, tail)| !head.is_empty() && !tail.is_empty()))
}
#[cfg(test)]
mod native_library_support_tests {
    use super::{FeatureClass, Host, Support, declare_support};

    #[test]
    fn a_logical_windows_name_can_resolve_to_a_recompiled_library() {
        for (host, expected) in [
            (Host::Windows, Support::Native),
            (Host::Linux, Support::Native),
            (Host::MacOs, Support::Native),
            (Host::Browser, Support::Reject),
            (Host::Wasi, Support::Reject),
        ] {
            assert_eq!(
                declare_support(
                    "ProjectPlugin.dll",
                    Some("Twice"),
                    &[("Long", false)],
                    Some("Long"),
                    false,
                    host,
                    false
                ),
                (FeatureClass::Windows, expected)
            );
        }
        assert_eq!(
            declare_support(
                "kernel32",
                Some("GetLastError"),
                &[],
                Some("Long"),
                false,
                Host::Linux,
                false
            ),
            (FeatureClass::Windows, Support::Replace)
        );
    }
}
