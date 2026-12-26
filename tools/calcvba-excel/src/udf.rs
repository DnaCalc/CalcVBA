//! A CalcVBA project's worksheet functions, as the XLL hosts them in Excel: every public
//! `Function` of the project's standard modules (not `Option Private Module`), called by
//! Excel's recalculation on its calculation thread with worksheet values ([`XlValue`]).
//!
//! An argument reaches the function as VBA's worksheet call passes it: a number as a Double,
//! an error value as `CVErr`, an empty cell as Empty, an array as a Variant array based at 1,
//! one-dimensional for one row (xll1 X2: `{1,2,3}` is `(1 To 3)`, `{1;2;3}` `(1 To 3, 1 To 1)`).
//! A declared parameter type converts it as VBA's conversion function does (`CLng`, `CBool`,
//! `CStr`, ...); a number that does not fit is `#NUM!` and anything else it cannot take, an
//! error value included, `#VALUE!`, without a call (X2: `Long` of 3E9 `#NUM!`, `String` of
//! `#N/A` `#VALUE!`). An omitted optional argument takes its default (Missing for a Variant
//! without one); an omitted required one, or one past the last parameter, is `#VALUE!`. A
//! run-time error the function does not handle is `#VALUE!`.
//!
//! Under the debugger ([`UdfHost::listen`], docs/design/vm3-debugger.md, Hosts) the project
//! runs on VM3 and a call stops in place at a breakpoint: the agent's command loop runs inside
//! the XLL call, below Excel's recalculation, so the cell keeps its old value until the IDE
//! continues (Excel, dba1 D1 a, c). The host's pump keeps Excel's window alive meanwhile; a call
//! into the stopped project from there runs no VBA and is `#VALUE!` (Excel does not evaluate a
//! conditional format when it repaints, xll1 X3, so no such call is known). The VBE's Reset at a stop ends the call as `End` does: `#VALUE!`
//! (dba1 D1 d).

use std::cell::RefCell;
use std::io;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use calcvba_bundle::NativeImplId;
use calcvba_bundle::coreir::CoreConst;
use calcvba_debug_agent::SessionDebugger;
use calcvba_debug_agent::hosted::Options;
use calcvba_hal::HostServices;
use calcvba_hal::adapters::builder::HostBuilder;
use calcvba_host::{
    Backend, BoundProcedure, Error, Module, OwnedSession, Parameter, ProcedureKind, Visibility,
    portability,
};
use calcvba_ir::CalcTy;
use calcvba_runtime::safe_array::SafeArray;
use calcvba_runtime::{VarType, Variant};
use calcvba_symbol::TypeLibResolver;
use calcvba_symbol::manifest as sym;

use crate::xloper::{XLERR_NUM, XLERR_VALUE, XlReference, XlValue};

/// What the handshake names as the host kind.
pub const HOST: &str = "excel-xll";

/// The most arguments Excel passes a worksheet function: its limit for a function call. Every
/// function is registered with that many when `xlfRegister` takes them ([`Registrar`]), so a
/// formula that passes more arguments than the function has parameters is accepted and gives
/// `#VALUE!`, as for a VBA worksheet function, and a `ParamArray` takes every argument the
/// formula passes.
pub const MAX_ARGUMENTS: usize = 255;

/// The longest argument text `xlfRegister` takes, in characters.
const MAX_ARGUMENT_TEXT: usize = 255;

/// `DISP_E_PARAMNOTFOUND`: the SCODE an omitted argument's Variant holds (`IsMissing`).
const DISP_E_PARAMNOTFOUND: i32 = 0x8002_0004_u32 as i32;

/// How the project runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Run {
    Vm3,
    Jit,
    /// VM3 with a source map, ready for [`UdfHost::listen`].
    Debugging,
}

/// One worksheet function.
#[derive(Clone)]
pub struct WorksheetFunction {
    pub module: String,
    pub procedure: String,
    /// The name formulas call it by: the procedure's, or `Module.Procedure` when another
    /// module has a public function of the same name.
    pub name: String,
    parameters: Vec<Parameter>,
    bound: BoundProcedure,
}

impl std::fmt::Debug for WorksheetFunction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorksheetFunction")
            .field("name", &self.name)
            .field("module", &self.module)
            .field("procedure", &self.procedure)
            .field("parameters", &self.argument_names())
            .finish_non_exhaustive()
    }
}

impl WorksheetFunction {
    /// The parameter names Excel's Function Arguments dialog shows.
    pub fn argument_names(&self) -> Vec<String> {
        self.parameters.iter().map(|p| p.name.clone()).collect()
    }

    /// `xlfRegister`'s type text: a value result and `arguments` value arguments.
    pub fn type_text(arguments: usize) -> String {
        "Q".repeat(arguments + 1)
    }

    /// `xlfRegister`'s type text for this function with `arguments` arguments: a value result,
    /// and for each argument `U` (values, arrays and references) when its parameter is a
    /// Variant or an object, a `ParamArray` or past the last parameter, so Excel passes a
    /// reference as it passes one to a VBA worksheet function (a Range, bd-ucdvc), else `Q`
    /// (values and arrays: Excel passes a reference's value, which the parameter's type
    /// converts).
    pub fn registered_type_text(&self, arguments: usize) -> String {
        std::iter::once('Q')
            .chain(
                (0..arguments).map(|index| match self.parameters.get(index) {
                    Some(parameter)
                        if !parameter.param_array
                            && !matches!(parameter.ty, CalcTy::Variant | CalcTy::Object(_)) =>
                    {
                        'Q'
                    }
                    _ => 'U',
                }),
            )
            .collect()
    }

    /// The fewest arguments it is registered with: its parameters before a `ParamArray`.
    pub fn least_arguments(&self) -> usize {
        self.parameters
            .iter()
            .take_while(|parameter| !parameter.param_array)
            .count()
    }

    /// `xlfRegister`'s argument text: the parameter names, cut after the last whole name that
    /// fits its 255 characters (only Excel's Function Arguments dialog shows them).
    pub fn argument_text(&self) -> String {
        let mut text = String::new();
        let mut length = 0;
        for name in self.argument_names() {
            let comma = usize::from(!text.is_empty());
            let units = name.encode_utf16().count();
            if length + comma + units > MAX_ARGUMENT_TEXT {
                break;
            }
            if comma == 1 {
                text.push(',');
            }
            text.push_str(&name);
            length += comma + units;
        }
        text
    }

    /// The Variants the procedure gets for these worksheet arguments, or the worksheet error
    /// (`XLERR_*`) when Excel's call fails before the procedure runs.
    fn arguments(&self, args: &[Variant], host: &dyn HostServices) -> Result<Vec<Variant>, i32> {
        let missing = |value: &Variant| value.as_scode() == Some(DISP_E_PARAMNOTFOUND);
        let mut values = Vec::with_capacity(self.parameters.len());
        for (index, parameter) in self.parameters.iter().enumerate() {
            if parameter.param_array {
                let mut rest: Vec<Variant> = args.get(index..).unwrap_or_default().to_vec();
                while rest.last().is_some_and(missing) {
                    rest.pop();
                }
                values.push(Variant::from_safearray(SafeArray::from_variants(rest)));
                return Ok(values);
            }
            let value = match args.get(index) {
                Some(value) if !missing(value) => convert(value.clone(), &parameter.ty, host)?,
                _ if !parameter.optional => return Err(XLERR_VALUE),
                _ => default_value(parameter, host)?,
            };
            values.push(value);
        }
        // An argument past the last parameter.
        if args
            .iter()
            .skip(self.parameters.len())
            .any(|value| !missing(value))
        {
            return Err(XLERR_VALUE);
        }
        Ok(values)
    }
}

/// Registers worksheet functions with as many arguments as `xlfRegister` takes: Excel's 255
/// when it takes them, else the widest registration it takes. Excel documents no limit on the
/// type text, and a build that registered 255 arguments (a type text of 256 characters)
/// registered no function in Excel 16.0.20625 (xll1 X6 rerun), so [`Registrar::negotiate`]
/// asks Excel first, through a probe registration, for the widest it takes. A narrower search
/// that halved after 254 could settle below a width Excel takes and cut a `ParamArray`
/// function's last arguments (cvr1 finding 14).
#[derive(Debug, Clone)]
pub struct Registrar {
    arguments: usize,
}

impl Default for Registrar {
    fn default() -> Self {
        Self {
            arguments: MAX_ARGUMENTS,
        }
    }
}

impl Registrar {
    /// The registrar for the widest registration Excel takes: `takes` registers a probe
    /// function with a type text and takes it back, saying whether Excel registered it. It
    /// tries 255 arguments, then 254 (a type text of 255 characters), then searches between
    /// for the widest Excel takes, taking that a width Excel takes means it takes every
    /// narrower one; 0 when Excel takes none.
    pub fn negotiate(mut takes: impl FnMut(&str) -> bool) -> Self {
        let mut try_width = |arguments| takes(&WorksheetFunction::type_text(arguments));
        let arguments = if try_width(MAX_ARGUMENTS) {
            MAX_ARGUMENTS
        } else if try_width(MAX_ARGUMENTS - 1) {
            MAX_ARGUMENTS - 1
        } else {
            // Excel takes `taken` (0: none known) and refuses `refused`.
            let (mut taken, mut refused) = (0, MAX_ARGUMENTS - 1);
            while refused - taken > 1 {
                let middle = (taken + refused) / 2;
                if try_width(middle) {
                    taken = middle;
                } else {
                    refused = middle;
                }
            }
            taken
        };
        Self { arguments }
    }

    /// [`Registrar::negotiate`] through a probe function: `register` is its `xlfRegister` with
    /// a type text and no function text, so that it defines no name, which Excel would keep
    /// ([`Registrations::unregister`]): the register id, or `None` when Excel refuses it. Each
    /// probe Excel registered is taken back at once through `excel`. With the registrar, the
    /// probes Excel did not take back.
    pub fn negotiate_with_probe(
        mut register: impl FnMut(&str) -> Option<f64>,
        mut excel: impl FnMut(Unregister<'_>) -> bool,
    ) -> (Self, Registrations) {
        let mut left = Registrations::default();
        let registrar = Self::negotiate(|types| {
            let Some(id) = register(types) else {
                return false;
            };
            let probe = Registrations(vec![(id, None)]);
            left.extend(probe.unregister(&mut excel));
            true
        });
        (registrar, left)
    }

    /// The arguments every function is registered with: the negotiated width, [`MAX_ARGUMENTS`]
    /// before any.
    pub fn arguments(&self) -> usize {
        self.arguments
    }

    /// Registers `function` through `register` (`xlfRegister` of the type text: the register
    /// id when Excel takes it) with the registrar's arguments, or with its parameters before a
    /// `ParamArray` when it has more: its register id and the arguments it was registered with.
    /// The probe has no function text, and Excel may refuse 255 arguments (a type text of 256
    /// characters) with one that it takes without: a function refused there is tried with 254,
    /// and every later one is registered with that once it is taken.
    pub fn register(
        &mut self,
        function: &WorksheetFunction,
        mut register: impl FnMut(&str) -> Option<f64>,
    ) -> Option<(f64, usize)> {
        let least = function.least_arguments();
        let arguments = self.arguments.max(least);
        let mut with = |arguments| {
            register(&function.registered_type_text(arguments)).map(|id| (id, arguments))
        };
        if let Some(registered) = with(arguments) {
            return Some(registered);
        }
        if arguments < MAX_ARGUMENTS || least == MAX_ARGUMENTS {
            return None;
        }
        let registered = with(MAX_ARGUMENTS - 1)?;
        self.arguments = MAX_ARGUMENTS - 1;
        Some(registered)
    }
}

/// The functions Excel registered: each register id with the function text it was registered
/// under (the width probe has none), which the XLL's unload takes back.
#[derive(Debug, Default, Clone)]
pub struct Registrations(Vec<(f64, Option<String>)>);

/// A C API call that takes a registration back.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Unregister<'a> {
    /// `xlfRegister` of a function text with macro type 0, which the Function Wizard does not
    /// list, and `xlfUnregister` of the id that gives.
    Hide(&'a str),
    /// `xlfUnregister` of a register id.
    Id(f64),
    /// `xlfSetName` of a function text with no definition, which deletes that name.
    Name(&'a str),
}

impl Registrations {
    /// Records the registration of `function_text` as register id `id`.
    pub fn push(&mut self, id: f64, function_text: &str) {
        self.0.push((id, Some(function_text.to_string())));
    }

    /// How many functions Excel registered.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether Excel registered none.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The function texts registered, in order.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.0.iter().filter_map(|(_, text)| text.as_deref())
    }

    /// Takes every registration back through `excel`, in the order they were made:
    /// `xlfUnregister` of its register id and, for one with a function text, `xlfSetName` of
    /// that text with no definition. `xlfRegister` also defines the text as a hidden name
    /// evaluating to the register id, and unregistering the id leaves the name defined
    /// (Microsoft, xlfUnregister (Form 1) and xlfSetName remarks; cvr1 finding 17). Excel does
    /// not delete it then either ("You cannot delete these names once they are Registered",
    /// Microsoft's xlAutoClose page; Excel 16.0.20625, whose `xlfSetName` answers TRUE: vbe2
    /// X8, rvf6 W3), so each function is first registered hidden: the Function Wizard does not
    /// list one of macro type 0 (Microsoft, xlfRegister (Form 1)).
    ///
    /// `excel` says whether Excel took it back (`xlfUnregister` and `xlfSetName` answer TRUE
    /// when they did); the registrations it did not take back are returned.
    pub fn unregister(&self, mut excel: impl FnMut(Unregister<'_>) -> bool) -> Registrations {
        let mut left = Registrations::default();
        for (id, function_text) in &self.0 {
            let text = function_text.as_deref();
            if let Some(text) = text {
                let _ = excel(Unregister::Hide(text));
            }
            let unregistered = excel(Unregister::Id(*id));
            let deleted = text.is_none_or(|text| excel(Unregister::Name(text)));
            if !(unregistered && deleted) {
                left.0.push((*id, function_text.clone()));
            }
        }
        left
    }

    /// Adds `other`'s registrations after these.
    pub fn extend(&mut self, other: Registrations) {
        self.0.extend(other.0);
    }
}

/// `value` as a parameter of type `ty` takes it: as VBA's conversion function for the type
/// converts it (`CLng`, `CBool`, `CStr`, ...). A number that does not fit is `#NUM!` (X2: `Long`
/// of 3E9); anything else the type cannot take, an error value included, is `#VALUE!` (X2:
/// `String` of `#N/A`, where `CStr` would give "Error 2042").
fn convert(value: Variant, ty: &CalcTy, host: &dyn HostServices) -> Result<Variant, i32> {
    let conversion = match ty {
        CalcTy::Variant => return Ok(value),
        CalcTy::Object(_) if value.vtype() == VarType::Object => return Ok(value),
        CalcTy::Bool => NativeImplId::CBool,
        CalcTy::Byte => NativeImplId::CByte,
        CalcTy::Integer => NativeImplId::CInt,
        CalcTy::Long => NativeImplId::CLng,
        CalcTy::LongLong => NativeImplId::CLngLng,
        CalcTy::Single => NativeImplId::CSng,
        CalcTy::Double => NativeImplId::CDbl,
        CalcTy::Currency => NativeImplId::CCur,
        CalcTy::Date => NativeImplId::CDate,
        CalcTy::Decimal => NativeImplId::CDec,
        CalcTy::Str | CalcTy::FixedStr(_) => NativeImplId::CStr,
        _ => return Err(XLERR_VALUE),
    };
    if matches!(
        value.vtype(),
        VarType::Error | VarType::Null | VarType::Object
    ) || value.holds_array()
    {
        return Err(XLERR_VALUE);
    }
    match calcvba_lib::invoke_context_free(conversion, std::slice::from_ref(&value), host) {
        Ok(converted) => Ok(converted),
        Err(calcvba_lib::ContextFreeInvokeError::Library(error)) if error.code == 6 => {
            Err(XLERR_NUM)
        }
        Err(_) => Err(XLERR_VALUE),
    }
}

/// An omitted optional argument: its declared default, else Missing for a Variant and the
/// type's zero value for any other type.
fn default_value(parameter: &Parameter, host: &dyn HostServices) -> Result<Variant, i32> {
    let value = match &parameter.default {
        None if parameter.ty == CalcTy::Variant => Variant::from_scode(DISP_E_PARAMNOTFOUND),
        None => Variant::empty(),
        Some(constant) => match constant {
            CoreConst::Empty => Variant::empty(),
            CoreConst::Null => Variant::null(),
            CoreConst::Nothing => return Err(XLERR_VALUE),
            CoreConst::Bool(value) => Variant::from_bool(*value),
            CoreConst::I16(value) => Variant::from_i16(*value),
            CoreConst::I32(value) => Variant::from_i32(*value),
            CoreConst::I64(value) => Variant::from_i64(*value),
            CoreConst::F64(bits) => Variant::from_f64(f64::from_bits(*bits)),
            CoreConst::F32(bits) => Variant::from_f32(f32::from_bits(*bits)),
            CoreConst::Currency(value) => Variant::from_currency_scaled_i64(*value),
            CoreConst::Date(bits) => Variant::from_date_f64(f64::from_bits(*bits)),
            CoreConst::Str(text) => Variant::from_string(text.as_str()),
            CoreConst::NullStr => Variant::from_string(""),
            CoreConst::Missing => Variant::from_scode(DISP_E_PARAMNOTFOUND),
        },
    };
    if value.as_scode() == Some(DISP_E_PARAMNOTFOUND) && parameter.ty != CalcTy::Variant {
        return Err(XLERR_VALUE);
    }
    convert(value, &parameter.ty, host)
}

/// Why a call gave no value.
#[derive(Debug)]
pub enum CallError {
    /// No such function, or arguments Excel's call refuses: the worksheet error (`XLERR_*`)
    /// for the cell.
    Arguments(i32),
    /// The session refused or the run failed (`Error::Reentry` while the project is stopped
    /// in the debugger, `Error::Ended` after the VBE's Reset, a run-time error).
    Session(Error),
}

/// Options for [`UdfHost::listen`].
#[derive(Default)]
pub struct DebugOptions {
    /// What the IDE shows as the debuggee: the project file.
    pub program: String,
    /// The file each module was read from, by module name (a referenced project's module as
    /// `Project.Module`, as [`UdfHost::load_file`] gives them).
    pub paths: Vec<(String, String)>,
    /// Wakes the owner thread from a transport thread (posts to its message loop), which then
    /// calls [`UdfHost::idle`].
    pub wake: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Keeps the owner thread's windows alive while VBA is stopped.
    pub pump: Option<(Box<dyn FnMut()>, Duration)>,
}

/// The project's worksheet functions in one session on Excel's calculation thread.
pub struct UdfHost {
    session: Rc<OwnedSession>,
    /// The host services arguments are converted with (the session's).
    services: Arc<dyn HostServices>,
    functions: Vec<WorksheetFunction>,
    debugger: RefCell<Option<SessionDebugger>>,
    /// Makes Excel's Range of a reference argument ([`UdfHost::set_references`]).
    references: RefCell<Option<References>>,
}

/// The host's Range for a reference Excel passed: `None` when it cannot make one.
pub type References = Box<dyn Fn(&XlReference) -> Option<Variant>>;

impl std::fmt::Debug for UdfHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UdfHost")
            .field("functions", &self.functions)
            .field("debugging", &self.debugging())
            .finish_non_exhaustive()
    }
}

impl UdfHost {
    /// Compile `manifest` (one project; its references are type libraries) and prepare its
    /// session. `host` supplies the application objects (Excel's `Application` as
    /// `Excel.Global`).
    pub fn load(
        manifest: &sym::SymbolProjectManifest,
        typelibs: Arc<dyn TypeLibResolver>,
        host: Option<Arc<dyn HostServices>>,
        run: Run,
    ) -> Result<Self, String> {
        if !manifest.reference_projects.is_empty() {
            return Err("the project references other VBA projects: load its closure".into());
        }
        Self::load_closure(std::slice::from_ref(manifest), typelibs, host, run)
    }

    /// [`Self::load`] of a project and the VBA projects it references: `manifests` holds the
    /// referenced projects first and the project last, as `calcvba_project` reads a closure.
    /// The project's own public functions are the worksheet functions. Under the debugger the
    /// project stops and the projects it references run without stopping (bd-jctdw).
    pub fn load_closure(
        manifests: &[sym::SymbolProjectManifest],
        typelibs: Arc<dyn TypeLibResolver>,
        host: Option<Arc<dyn HostServices>>,
        run: Run,
    ) -> Result<Self, String> {
        let (manifest, references) = manifests.split_last().ok_or("no project")?;
        let mode = portability::Mode::Native;
        let module = match run {
            Run::Debugging if references.is_empty() => {
                Module::load_project_for_debugging(manifest, typelibs, mode)
            }
            Run::Debugging => Module::load_project_graph_for_debugging(manifests, typelibs, mode),
            Run::Vm3 | Run::Jit if references.is_empty() => {
                Module::load_project_with_portability(manifest, &*typelibs, mode)
            }
            Run::Vm3 | Run::Jit => {
                Module::load_project_graph_with_portability(manifests, &*typelibs, mode)
            }
        }
        .map_err(|error| error.to_string())?;
        let services = host.unwrap_or_else(|| HostBuilder::new().build());
        let module = module.with_host(Arc::clone(&services));
        let backend = if run == Run::Jit {
            Backend::Jit
        } else {
            Backend::Interpreter
        };
        let session = module
            .into_session(backend)
            .map_err(|error| error.to_string())?;
        let public: Vec<_> = session
            .procedures()
            .filter(|p| {
                p.kind == ProcedureKind::Function
                    && p.visibility == Visibility::Public
                    && !p.option_private_module
            })
            .cloned()
            .collect();
        let mut functions = Vec::with_capacity(public.len());
        for procedure in &public {
            let shared = public
                .iter()
                .filter(|other| other.name.eq_ignore_ascii_case(&procedure.name))
                .count()
                > 1;
            let bound = session
                .bind(&procedure.module, &procedure.name, ProcedureKind::Function)
                .map_err(|error| error.to_string())?;
            functions.push(WorksheetFunction {
                module: procedure.module.clone(),
                procedure: procedure.name.clone(),
                name: if shared {
                    format!("{}.{}", procedure.module, procedure.name)
                } else {
                    procedure.name.clone()
                },
                parameters: procedure.parameters.clone(),
                bound,
            });
        }
        Ok(Self {
            session: Rc::new(session),
            services,
            functions,
            debugger: RefCell::new(None),
            references: RefCell::new(None),
        })
    }

    /// Load the project file at `path` (`.basproj`, `.vbp`): see [`Self::load`]. Also gives
    /// the file each module was read from, for the debugger, when the module compiled from
    /// that file's text as it is: the project's modules by name, a referenced project's as
    /// `Project.Module`.
    pub fn load_file(
        path: &Path,
        typelibs: Arc<dyn TypeLibResolver>,
        host: Option<Arc<dyn HostServices>>,
        run: Run,
    ) -> Result<(Self, Vec<(String, String)>), String> {
        let closure =
            calcvba_project::load_project_closure_files(path).map_err(|error| error.to_string())?;
        let (project, references) = closure
            .split_last()
            .ok_or("the project file holds no project")?;
        // The project's modules by name, a referenced project's as `Project.Module`.
        let paths = std::iter::once((project, false))
            .chain(references.iter().map(|unit| (unit, true)))
            .flat_map(|(unit, qualified)| {
                unit.module_files
                    .iter()
                    .filter(|file| {
                        unit.manifest.modules.iter().any(|module| {
                            module.module_name.eq_ignore_ascii_case(&file.module_name)
                                && module.source == file.text
                        })
                    })
                    .map(move |file| {
                        let name = if qualified {
                            format!("{}.{}", unit.manifest.project_name, file.module_name)
                        } else {
                            file.module_name.clone()
                        };
                        (name, file.path.to_string_lossy().into_owned())
                    })
            })
            .collect();
        let manifests: Vec<_> = closure.iter().map(|unit| unit.manifest.clone()).collect();
        let host = Self::load_closure(&manifests, typelibs, host, run)?;
        Ok((host, paths))
    }

    /// The worksheet functions, in registration order.
    pub fn functions(&self) -> &[WorksheetFunction] {
        &self.functions
    }

    /// Call worksheet function `index` with the arguments Excel passed: the value for the
    /// cell, `#VALUE!` when the call fails.
    pub fn call(&self, index: usize, args: &[XlValue]) -> XlValue {
        let args = {
            let references = self.references.borrow();
            let converted: Option<Vec<Variant>> = args
                .iter()
                .map(|arg| match arg {
                    XlValue::Reference(reference) => {
                        references.as_ref().and_then(|range| range(reference))
                    }
                    value => Some(value.to_variant()),
                })
                .collect();
            match converted {
                Some(args) => args,
                // No Range for a reference: VBA cannot be called as Excel calls it.
                None => return XlValue::Err(XLERR_VALUE),
            }
        };
        match self.invoke(index, &args) {
            Ok(value) => XlValue::from_result(&value),
            Err(CallError::Arguments(code)) => XlValue::Err(code),
            Err(CallError::Session(_)) => XlValue::Err(XLERR_VALUE),
        }
    }

    /// Sets how a reference argument becomes Excel's Range, which VBA gets for it: the XLL asks
    /// Excel's object model. Without it a call given a reference is `#VALUE!`.
    pub fn set_references(&self, references: References) {
        *self.references.borrow_mut() = Some(references);
    }

    /// Call worksheet function `index` with the Variants VBA's worksheet call passes.
    pub fn invoke(&self, index: usize, args: &[Variant]) -> Result<Variant, CallError> {
        let function = self
            .functions
            .get(index)
            .ok_or(CallError::Arguments(XLERR_VALUE))?;
        let args = function
            .arguments(args, &*self.services)
            .map_err(CallError::Arguments)?;
        // Excel's recalculation sets no step limit.
        self.session
            .call_bound(&function.bound, &args, u64::MAX)
            .map_err(CallError::Session)
    }

    /// Turn the debugger on: listen for an IDE (`calcvba-cli dap` attaches to this process by
    /// its id) with the agent in the session. Needs [`Run::Debugging`].
    pub fn listen(&self, options: DebugOptions) -> io::Result<()> {
        let mut debugger = self
            .debugger
            .try_borrow_mut()
            .map_err(|_| io::Error::other("the debugger is busy"))?;
        if debugger.is_some() {
            return Ok(());
        }
        *debugger = Some(SessionDebugger::listen(
            Rc::clone(&self.session),
            Options {
                host: HOST.into(),
                program: options.program,
                paths: options.paths,
                texts: Vec::new(),
                wake: options.wake,
                pump: options.pump,
                on_edit: None,
            },
        )?);
        Ok(())
    }

    /// Whether the debugger is on.
    pub fn debugging(&self) -> bool {
        self.debugger.try_borrow().is_ok_and(|d| d.is_some())
    }

    /// The rendezvous file an IDE reads to attach, while the debugger is on.
    pub fn rendezvous(&self) -> Option<std::path::PathBuf> {
        let debugger = self.debugger.try_borrow().ok()?;
        debugger.as_ref().map(|d| d.rendezvous().to_path_buf())
    }

    /// The owner thread's idle handler, when the wake-up arrives: the agent answers what the
    /// IDE sent while no VBA runs. `false` while a call runs or is stopped (the agent answers
    /// there) or when the debugger is off.
    pub fn idle(&self) -> bool {
        self.debugger
            .try_borrow()
            .is_ok_and(|debugger| debugger.as_ref().is_some_and(SessionDebugger::idle))
    }

    /// Turn the debugger off (an attached IDE sees its connection close). Refused while a
    /// call is stopped.
    pub fn stop_debugging(&self) -> io::Result<()> {
        let mut debugger = self
            .debugger
            .try_borrow_mut()
            .map_err(|_| io::Error::other("the debugger is busy"))?;
        if debugger.as_ref().is_some_and(|d| !d.idle()) {
            return Err(io::Error::other(
                "VBA is running or stopped in the debugger",
            ));
        }
        drop(debugger.take());
        Ok(())
    }
}
