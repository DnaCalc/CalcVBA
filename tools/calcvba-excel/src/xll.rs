//! The XLL loader: the same DLL opened by `RegisterXLL`.
//!
//! `xlAutoOpen` registers `CALCVBA.RUN(source, module, entry, backend)`, which compiles
//! `source` as the standard module `module` (with Excel's type library referenced), registers
//! the hosting Excel's `Application` as the instance of `Excel.Global`, and returns
//! `module.entry()` as text; and `CALCVBA.STATUS()`, which says what the XLL loaded.
//!
//! With `CALCVBA_XLL_PROJECT` naming a project file (`.basproj`, `.vbp`) in Excel's
//! environment, `xlAutoOpen` also loads that project and registers its public functions as
//! worksheet functions ([`crate::udf`]), not thread-safe, so Excel's recalculation calls them
//! on its calculation (main) thread. Each is registered with as many arguments as
//! `xlfRegister` takes, up to 255, Excel's limit for a function call: the registrar
//! ([`crate::udf::Registrar`]) asks Excel first through a probe with no function name,
//! registered and taken back at once, and `CALCVBA.STATUS()` says when Excel took fewer. The
//! XLL exports 1024 of them, each reading only the arguments Excel passed it
//! ([`crate::slots`]), and `CALCVBA.STATUS()` names any function past those as not registered.
//! `xlAutoClose` unregisters every function it registered, takes it out of the Function Wizard
//! and deletes the hidden name `xlfRegister` defined for it ([`crate::udf::Registrations`]);
//! Excel keeps that name all the same (Microsoft, xlAutoClose).
//! `CALCVBA_XLL_BACKEND=jit` runs them on the JIT; the default is VM3.
//! `CALCVBA_XLL_DEBUG=1` puts the project under the debugger
//! (docs/design/vm3-debugger.md, Hosts): the XLL listens for an IDE, which attaches to Excel's
//! process id (`calcvba-cli dap`, `attach {processId}`).
//!
//! Under the debugger a worksheet function stops at a breakpoint inside its XLL call, below
//! Excel's recalculation, as the VBE stops a VBA worksheet function (dba1 D1): the agent's
//! command loop runs there and pumps Excel's messages every 10 ms, so Excel keeps painting.
//! Keyboard and mouse wheel input is dropped meanwhile, as Excel ignores it with the VBE
//! stopped there, and Excel's main windows are disabled, as they are there
//! ([`crate::stopped`]). While stopped the XLL answers incoming COM calls on this
//! thread through its own message filter: calls on accessibility interfaces that read or
//! select run, so UI Automation reads Excel as with the VBE stopped, and every other call, the
//! object model's and the accessibility methods that act (setting a value, invoking, toggling,
//! scrolling, ...) among them, is answered `SERVERCALL_RETRYLATER`, as the VBE stopped in a
//! recalculation does
//! (xll1 X4: reject type 2; a caller without a filter of its own gets `RPC_E_CALL_REJECTED`).
//! `CALCVBA_XLL_FILTER_LOG` naming a file appends one line per incoming call while stopped:
//! the call type, interface, method and the answer. A call into the stopped project from the
//! pump runs no VBA and gives `#VALUE!` (Excel does not evaluate a conditional format when it
//! repaints, xll1 X3, so no such call is known). A `WM_QUIT` the pump takes is posted again
//! once the stopped call returns. Between recalculations a message-only window on the
//! calculation thread receives the agent's wake-up and lets it answer the IDE.
//!
//! The hosting Excel is found from `xlGetHwnd`: its `XLMAIN` window, the `EXCEL7` child, and
//! `AccessibleObjectFromWindow(OBJID_NATIVEOM)` (the bd-p5bb identity rule), never the
//! Running Object Table.

use crate::abi::{Dispatch, Entry, failure, register, run};
use crate::slots::{PROBE, SLOTS, set_handler};
use crate::stopped::{
    DisabledWindows, Incoming, Pumped, iid_text, incoming_call, interface_name, while_stopped,
};
use crate::udf::{DebugOptions, MAX_ARGUMENTS, Registrar, Registrations, Run, UdfHost, Unregister};
use crate::xloper::{
    XLERR_VALUE, XLTYPE_ERR, XLTYPE_NUM, XLTYPE_STR, XlReference, XlValue, Xloper12, free_result,
};
use calcvba_engine::{Engine, HostConfig};
use calcvba_hal::HostServices;
use calcvba_hal::model::HostPolicy;
use calcvba_symbol::manifest as sym;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use windows_sys::Win32::Foundation::{
    HWND, LPARAM, LRESULT, SysAllocString, SysFreeString, WPARAM,
};
use windows_sys::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    GetModuleHandleExW, GetModuleHandleW, GetProcAddress,
};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::System::Variant::{VARIANT, VT_BSTR, VT_DISPATCH, VariantClear};
use windows_sys::Win32::UI::Accessibility::AccessibleObjectFromWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EnumChildWindows,
    EnumThreadWindows, GetClassNameW, HWND_MESSAGE, MSG, PM_REMOVE, PeekMessageW, PostMessageW,
    PostQuitMessage, RegisterClassW, TranslateMessage, WM_APP, WNDCLASSW,
};
use windows_sys::core::GUID;

const XL_SPECIAL: i32 = 0x4000;
const XL_FREE: i32 = XL_SPECIAL;
const XL_GET_NAME: i32 = 9 | XL_SPECIAL;
const XL_GET_HWND: i32 = 8 | XL_SPECIAL;
const XL_SHEET_NM: i32 = 5 | XL_SPECIAL;
const XLF_REGISTER: i32 = 149;
const XLF_UNREGISTER: i32 = 201;
const XLF_SET_NAME: i32 = 88;
/// The export of `CALCVBA.STATUS()`.
const STATUS_EXPORT: &str = "calcvba_xll_status";
const OBJID_NATIVEOM: i32 = 0xFFFF_FFF0_u32 as i32;
const EXCEL_GLOBAL: &str = "{00020812-0000-0000-C000-000000000046}";
const EXCEL_LIBID: &str = "{00020813-0000-0000-C000-000000000046}";
const IID_IDISPATCH: GUID = GUID::from_u128(0x0002_0400_0000_0000_c000_0000_0000_0046);

/// The environment variables that choose the project and how it runs.
const PROJECT_VARIABLE: &str = "CALCVBA_XLL_PROJECT";
const DEBUG_VARIABLE: &str = "CALCVBA_XLL_DEBUG";
const BACKEND_VARIABLE: &str = "CALCVBA_XLL_BACKEND";

/// How often the stopped call pumps Excel's messages while no request arrives.
const PUMP_INTERVAL: Duration = Duration::from_millis(10);

/// The wake-up the agent's transport threads post to the message-only window.
const WM_CALCVBA_WAKE: u32 = WM_APP + 0x0C5A;

type MdCallBack12 = unsafe extern "system" fn(i32, i32, *mut *mut Xloper12, *mut Xloper12) -> i32;

/// `Excel12v` over the host's `MdCallBack12`.
fn excel(function: i32, args: &mut [&mut Xloper12]) -> Option<Xloper12> {
    // SAFETY: the hosting EXCEL.EXE exports MdCallBack12 with this signature; the argument
    // and result XLOPER12s are live for the call.
    unsafe {
        let callback = GetProcAddress(
            GetModuleHandleW(core::ptr::null()),
            c"MdCallBack12".as_ptr().cast(),
        )?;
        let callback: MdCallBack12 = core::mem::transmute(callback);
        let mut pointers: Vec<*mut Xloper12> = args
            .iter_mut()
            .map(|arg| core::ptr::from_mut(*arg))
            .collect();
        let mut result = Xloper12 {
            val: [0; 3],
            xltype: 0,
        };
        let status = callback(
            function,
            pointers.len() as i32,
            pointers.as_mut_ptr(),
            &mut result,
        );
        (status == 0).then_some(result)
    }
}

/// A length-prefixed UTF-16 string the XLOPER12 points into.
struct XlString(Vec<u16>);

impl XlString {
    fn new(text: &str) -> Self {
        let mut units: Vec<u16> = text.encode_utf16().take(32767).collect();
        units.insert(0, units.len() as u16);
        Self(units)
    }

    fn oper(&mut self) -> Xloper12 {
        Xloper12 {
            val: [self.0.as_mut_ptr() as u64, 0, 0],
            xltype: XLTYPE_STR,
        }
    }
}

/// The text of a string XLOPER12 (anything else is "").
///
/// # Safety
/// `oper` is null or a live XLOPER12 from Excel.
unsafe fn oper_text(oper: *const Xloper12) -> String {
    // SAFETY: per the caller.
    match unsafe { XlValue::read(oper) } {
        XlValue::Str(units) => String::from_utf16_lossy(&units),
        _ => String::new(),
    }
}

/// The number in a numeric XLOPER12.
///
/// # Safety
/// `oper` is null or a live XLOPER12 from Excel.
unsafe fn oper_number(oper: *const Xloper12) -> Option<f64> {
    // SAFETY: per the caller.
    match unsafe { XlValue::read(oper) } {
        XlValue::Num(number) => Some(number),
        _ => None,
    }
}

/// Whether an `xlfRegister` result is a register id: a call can return xlretSuccess with an `xltypeErr` result.
fn register_succeeded(result: &Xloper12) -> bool {
    result.xltype & 0x0FFF != XLTYPE_ERR
}

/// How `xlfRegister` registers a function name (its macro type).
#[derive(Clone, Copy)]
enum Listed {
    /// 0: a worksheet function the Function Wizard does not list.
    No,
    /// 1: a worksheet function.
    Yes,
}

/// `xlfRegister` of export `procedure` as worksheet function `function`: its register id.
fn register_function(
    dll: &mut Xloper12,
    procedure: &str,
    types: &str,
    function: &str,
    arguments: &str,
    listed: Listed,
) -> Option<f64> {
    let mut procedure = XlString::new(procedure);
    let mut types = XlString::new(types);
    let mut function = XlString::new(function);
    let mut arguments = XlString::new(arguments);
    let mut category = XlString::new("CalcVBA");
    let mut kind = Xloper12::number(match listed {
        Listed::No => 0.0,
        Listed::Yes => 1.0,
    });
    call_register(&mut [
        dll,
        &mut procedure.oper(),
        &mut types.oper(),
        &mut function.oper(),
        &mut arguments.oper(),
        &mut kind,
        &mut category.oper(),
    ])
}

/// `xlfRegister` of export `procedure` with no function text, so that it defines no name: its
/// register id.
fn register_unnamed(dll: &mut Xloper12, procedure: &str, types: &str) -> Option<f64> {
    let mut procedure = XlString::new(procedure);
    let mut types = XlString::new(types);
    call_register(&mut [dll, &mut procedure.oper(), &mut types.oper()])
}

/// `xlfRegister`: the register id.
fn call_register(args: &mut [&mut Xloper12]) -> Option<f64> {
    let mut registered = excel(XLF_REGISTER, args)?;
    let id = (register_succeeded(&registered) && registered.kind() == XLTYPE_NUM)
        .then(|| f64::from_bits(registered.val[0]));
    // xlfRegister's result (a register id or an error) is Excel's to free.
    let _ = excel(XL_FREE, &mut [&mut registered]);
    id
}

/// The XLL's state on Excel's calculation thread.
#[derive(Default)]
struct Loaded {
    host: Option<Rc<UdfHost>>,
    /// What `CALCVBA.STATUS()` says.
    status: String,
    /// The functions Excel registered, which `xlAutoClose` takes back.
    registered: Registrations,
    /// The arguments each slot's function was registered with: what Excel passes it.
    arguments: Vec<usize>,
    /// The project's host services, until Excel's `Application` is registered in them (it
    /// needs a workbook window).
    pending_application: Option<Arc<dyn HostServices>>,
    /// The message-only window the agent's wake-up is posted to.
    window: Option<WakeWindow>,
}

thread_local! {
    static LOADED: RefCell<Loaded> = RefCell::new(Loaded::default());
    /// The text of the last result, which Excel copies before the next call.
    static RESULT: RefCell<XlString> = RefCell::new(XlString::new(""));
    static RESULT_OPER: RefCell<Xloper12> = const { RefCell::new(Xloper12 { val: [0; 3], xltype: XLTYPE_STR }) };
}

/// Registers `CALCVBA.RUN` and `CALCVBA.STATUS`, and the project's worksheet functions.
#[unsafe(no_mangle)]
pub extern "system" fn xlAutoOpen() -> i32 {
    let Some(mut name) = excel(XL_GET_NAME, &mut []) else {
        return 0;
    };
    // Q result, four Q arguments; `#` (a macro-sheet function) may use the C API and the
    // object model while it runs.
    let run = register_function(
        &mut name,
        "calcvba_xll_run",
        "QQQQQ#",
        "CALCVBA.RUN",
        "source,module,entry,backend",
        Listed::Yes,
    );
    let status = register_function(
        &mut name,
        STATUS_EXPORT,
        "Q",
        "CALCVBA.STATUS",
        "",
        Listed::Yes,
    );
    set_handler(call_slot);
    let mut registered = Registrations::default();
    for (id, text) in [(run, "CALCVBA.RUN"), (status, "CALCVBA.STATUS")] {
        if let Some(id) = id {
            registered.push(id, text);
        }
    }
    let mut arguments = Vec::new();
    let text = open_project(&mut name, &mut registered, &mut arguments);
    LOADED.with(|loaded| {
        let mut loaded = loaded.borrow_mut();
        loaded.status = text;
        loaded.registered = registered;
        loaded.arguments = arguments;
    });
    let _ = excel(XL_FREE, &mut [&mut name]);
    i32::from(run.is_some())
}

/// Turns the debugger off, unregisters the worksheet functions, takes their names out of the
/// Function Wizard and deletes them, and drops the project.
#[unsafe(no_mangle)]
pub extern "system" fn xlAutoClose() -> i32 {
    let loaded = LOADED.with(|loaded| std::mem::take(&mut *loaded.borrow_mut()));
    if let Some(mut dll) = excel(XL_GET_NAME, &mut []) {
        // Nothing is left to report a refusal to while Excel unloads the XLL.
        let _ = loaded
            .registered
            .unregister(|call| unregister_call(&mut dll, call));
        let _ = excel(XL_FREE, &mut [&mut dll]);
    }
    if let Some(host) = &loaded.host {
        let _ = host.stop_debugging();
    }
    drop(loaded);
    1
}

/// One call that takes a registration of this XLL (`dll`) back: whether Excel took it back.
/// `xlfUnregister` and `xlfSetName` answer TRUE when they did, and FALSE, or `#VALUE!` for an
/// argument they reject, when not.
fn unregister_call(dll: &mut Xloper12, call: Unregister<'_>) -> bool {
    let result = match call {
        Unregister::Hide(text) => {
            return register_function(dll, STATUS_EXPORT, "Q", text, "", Listed::No)
                .is_some_and(|id| unregister_call(dll, Unregister::Id(id)));
        }
        Unregister::Id(id) => excel(XLF_UNREGISTER, &mut [&mut Xloper12::number(id)]),
        Unregister::Name(text) => {
            let mut text = XlString::new(text);
            excel(XLF_SET_NAME, &mut [&mut text.oper()])
        }
    };
    let Some(mut result) = result else {
        return false;
    };
    // SAFETY: the result Excel just returned, live until it is freed below.
    let answer = unsafe { XlValue::read(&result) };
    let taken = matches!(answer, XlValue::Bool(true));
    let _ = excel(XL_FREE, &mut [&mut result]);
    taken
}

/// Gives back a result the XLL made (`xlbitDLLFree`).
///
/// # Safety
/// `oper` is a result one of this XLL's worksheet functions returned.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn xlAutoFree12(oper: *mut Xloper12) {
    // SAFETY: per the caller, a result `XlValue::into_result` made.
    unsafe { free_result(oper) };
}

/// `CALCVBA.STATUS()`: the project the XLL loaded, how it runs, or why it did not load.
#[unsafe(no_mangle)]
pub extern "system" fn calcvba_xll_status() -> *mut Xloper12 {
    let text = LOADED.with(|loaded| loaded.borrow().status.clone());
    XlValue::text(&text).into_result()
}

/// Loads the project `CALCVBA_XLL_PROJECT` names and registers its worksheet functions (their
/// registrations in `registered`, each slot's arguments in `arguments`); the status text.
fn open_project(
    dll: &mut Xloper12,
    registered: &mut Registrations,
    arguments: &mut Vec<usize>,
) -> String {
    let Ok(path) = std::env::var(PROJECT_VARIABLE) else {
        return format!("no project: {PROJECT_VARIABLE} is not set");
    };
    let run = if std::env::var(DEBUG_VARIABLE).is_ok_and(|value| value == "1") {
        Run::Debugging
    } else if std::env::var(BACKEND_VARIABLE).is_ok_and(|value| value.eq_ignore_ascii_case("jit")) {
        Run::Jit
    } else {
        Run::Vm3
    };
    let mut engine = Engine::new(HostConfig::vm3());
    engine.set_host_policy(HostPolicy::native());
    let services = engine.host_services();
    let pending = (!register_application(&*services)).then(|| Arc::clone(&services));
    let (host, paths) = match UdfHost::load_file(
        std::path::Path::new(&path),
        Arc::new(calcvba_symbol::CatalogTypeLibResolver),
        Some(services),
        run,
    ) {
        Ok(loaded) => loaded,
        Err(error) => return format!("{path}: {error}"),
    };
    host.set_references(Box::new(range));
    let host = Rc::new(host);
    let slots = SLOTS.len();
    let mut count = 0;
    let mut skipped = Vec::new();
    // The width probe ([`PROBE`], registered with no function name) is taken back at once; one
    // Excel did not take back is reported and tried again at unload.
    let (mut registrar, probes_left) = if host.functions().is_empty() {
        (Registrar::default(), Registrations::default())
    } else {
        let dll = RefCell::new(&mut *dll);
        Registrar::negotiate_with_probe(
            |types| register_unnamed(&mut dll.borrow_mut(), PROBE, types),
            |call| unregister_call(&mut dll.borrow_mut(), call),
        )
    };
    for (index, function) in host.functions().iter().enumerate() {
        if index >= slots {
            skipped.push(function.name.clone());
            continue;
        }
        let names = function.argument_text();
        match registrar.register(function, |types| {
            register_function(
                dll,
                SLOTS[index],
                types,
                &function.name,
                &names,
                Listed::Yes,
            )
        }) {
            Some((id, width)) => {
                registered.push(id, &function.name);
                arguments.resize(index, 0);
                arguments.push(width);
                count += 1;
            }
            None => skipped.push(function.name.clone()),
        }
    }
    let mut status = format!(
        "{path}: {count} worksheet functions on {}",
        match run {
            Run::Vm3 => "VM3",
            Run::Jit => "the JIT",
            Run::Debugging => "VM3 under the debugger",
        }
    );
    if count > 0 && registrar.arguments() < MAX_ARGUMENTS {
        status.push_str(&format!(
            "; registered with {} arguments (xlfRegister refused {MAX_ARGUMENTS})",
            registrar.arguments()
        ));
    }
    if !skipped.is_empty() {
        status.push_str(&format!("; not registered: {}", skipped.join(", ")));
    }
    if !probes_left.is_empty() {
        status.push_str(&format!(
            "; Excel did not take back {} of the width probes (xlfUnregister did not answer TRUE)",
            probes_left.len()
        ));
        registered.extend(probes_left);
    }
    if run == Run::Debugging {
        match WakeWindow::create() {
            Ok(window) => {
                let wake = window.waker();
                let listened = host.listen(DebugOptions {
                    program: path.clone(),
                    paths,
                    wake: Some(wake),
                    pump: Some((Box::new(pump), PUMP_INTERVAL)),
                });
                match listened {
                    Ok(()) => status.push_str(&format!(
                        "; attach an IDE to process {} ({})",
                        std::process::id(),
                        host.rendezvous()
                            .map(|path| path.display().to_string())
                            .unwrap_or_default()
                    )),
                    Err(error) => {
                        status.push_str(&format!("; the debugger did not start: {error}"))
                    }
                }
                LOADED.with(|loaded| loaded.borrow_mut().window = Some(window));
            }
            Err(error) => status.push_str(&format!("; the debugger did not start: {error}")),
        }
    }
    LOADED.with(|loaded| {
        let mut loaded = loaded.borrow_mut();
        loaded.host = Some(host);
        loaded.pending_application = pending;
    });
    status
}

/// Registers the hosting Excel's `Application` as the instance of `Excel.Global` in
/// `services`; false while Excel has no workbook window to find it from.
fn register_application(services: &dyn HostServices) -> bool {
    let Ok(application) = host_application() else {
        return false;
    };
    // SAFETY: a retained reference, which the registry takes over.
    unsafe {
        services
            .com()
            .register_app_object(EXCEL_GLOBAL, application.retained())
    }
    .is_ok()
}

/// Worksheet function `index` called by Excel through its slot export ([`crate::slots`]).
///
/// # Safety
/// `args` holds the live XLOPER12s Excel passed, as many as the slot's function was
/// registered with; no more are read.
unsafe fn call_slot(index: usize, args: *const *const Xloper12) -> *mut Xloper12 {
    // The project is taken out of the thread's state first: a call Excel makes while this
    // one is stopped reads it again.
    let (host, pending, width) = LOADED.with(|loaded| {
        let loaded = loaded.borrow();
        (
            loaded.host.clone(),
            loaded.pending_application.clone(),
            loaded.arguments.get(index).copied().unwrap_or(0),
        )
    });
    let Some(host) = host else {
        return XlValue::Err(XLERR_VALUE).into_result();
    };
    if let Some(services) = pending
        && register_application(&*services)
    {
        LOADED.with(|loaded| loaded.borrow_mut().pending_application = None);
    }
    let values: Vec<XlValue> = (0..width.min(MAX_ARGUMENTS))
        .map(|i| {
            // SAFETY: Excel's live arguments, as many as the function was registered with.
            let arg = unsafe { *args.add(i) };
            // SAFETY: a live XLOPER12 or null.
            let mut value = unsafe { XlValue::read(arg) };
            if let XlValue::Reference(reference) = &mut value {
                // SAFETY: a reference Excel passed is a live XLOPER12.
                reference.sheet = sheet_name(unsafe { &*arg });
            }
            value
        })
        .collect();
    let call = Call::enter();
    let value = host.call(index, &values);
    drop(call);
    value.into_result()
}

thread_local! {
    /// How many worksheet function calls are on this thread's stack.
    static CALLS: Cell<u32> = const { Cell::new(0) };
    /// The message filter the stopped call registered, and the one it replaced.
    static FILTER: Cell<Option<*mut core::ffi::c_void>> = const { Cell::new(None) };
    /// A `WM_QUIT` the pump took while stopped, posted again once the call returns.
    static QUIT: Cell<Option<i32>> = const { Cell::new(None) };
    /// Excel's main windows the stopped call disabled.
    static DISABLED: Cell<DisabledWindows<HWND>> = const { Cell::new(DisabledWindows::none()) };
}

/// One worksheet function call on this thread: the outermost call, once it returns, gives
/// back the message filter its stop registered, enables the windows its stop disabled and posts
/// a `WM_QUIT` the pump took.
struct Call;

impl Call {
    fn enter() -> Self {
        CALLS.with(|calls| calls.set(calls.get() + 1));
        Self
    }
}

impl Drop for Call {
    fn drop(&mut self) {
        let outermost = CALLS.with(|calls| {
            calls.set(calls.get() - 1);
            calls.get() == 0
        });
        if !outermost {
            return;
        }
        if let Some(previous) = FILTER.with(Cell::take) {
            PREVIOUS_FILTER.with(|slot| slot.set(core::ptr::null_mut()));
            // SAFETY: puts back the filter registered before the stop.
            unsafe { CoRegisterMessageFilter(previous, core::ptr::null_mut()) };
            if !previous.is_null() {
                // SAFETY: the reference CoRegisterMessageFilter gave for the old filter, which
                // the registration above took its own reference to.
                unsafe { com_release(previous) };
            }
        }
        let mut disabled = DISABLED.with(|disabled| disabled.replace(DisabledWindows::none()));
        disabled.resume(|window| {
            // SAFETY: a window handle; EnableWindow does nothing for a window that is gone.
            unsafe { EnableWindow(window, 1) };
        });
        if let Some(code) = QUIT.with(Cell::take) {
            // SAFETY: posts to this thread's own queue.
            unsafe { PostQuitMessage(code) };
        }
    }
}

/// The agent's pump while a worksheet function is stopped: Excel's messages, so its windows
/// paint and answer UI Automation, with external COM calls refused, keyboard and mouse wheel
/// input dropped ([`while_stopped`]) and Excel's main windows disabled ([`DisabledWindows`]).
fn pump() {
    if CALLS.with(Cell::get) > 0 {
        // Out of the cell while EnableWindow sends Excel's windows their messages.
        let mut disabled = DISABLED.with(|disabled| disabled.replace(DisabledWindows::none()));
        disabled.stop(main_windows, |window| {
            // SAFETY: a live window of this thread; nonzero when it was disabled already.
            unsafe { EnableWindow(window, 0) == 0 }
        });
        DISABLED.with(|slot| slot.set(disabled));
    }
    if CALLS.with(Cell::get) > 0 && FILTER.with(|filter| filter.get().is_none()) {
        let mut previous: *mut core::ffi::c_void = core::ptr::null_mut();
        // SAFETY: a static filter object on this STA thread; the previous one comes back
        // with a reference, kept until the call returns.
        let registered = unsafe {
            CoRegisterMessageFilter(
                core::ptr::from_ref(&STOPPED_FILTER).cast_mut().cast(),
                &mut previous,
            )
        };
        if registered >= 0 {
            FILTER.with(|filter| filter.set(Some(previous)));
            // Excel's own filter still answers the calls this one does not.
            PREVIOUS_FILTER.with(|slot| slot.set(previous));
        }
    }
    // SAFETY: MSG is plain data; this thread's own queue, each message dispatched to its
    // window procedure.
    unsafe {
        let mut message: MSG = core::mem::zeroed();
        while PeekMessageW(&mut message, core::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
            match while_stopped(message.message) {
                Pumped::Quit => {
                    QUIT.with(|quit| quit.set(Some(message.wParam as i32)));
                    break;
                }
                Pumped::Drop => {}
                Pumped::Dispatch => {
                    TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
        }
    }
}

/// Excel's main windows: this thread's top-level windows of class `XLMAIN`, one for each
/// workbook window.
fn main_windows() -> Vec<HWND> {
    unsafe extern "system" fn add(window: HWND, windows: isize) -> i32 {
        let mut class = [0u16; 16];
        // SAFETY: a live window of this thread and a bounded buffer.
        let len = unsafe { GetClassNameW(window, class.as_mut_ptr(), class.len() as i32) };
        if String::from_utf16_lossy(&class[..len.max(0) as usize]) == "XLMAIN" {
            // SAFETY: `windows` is the caller's list, live for the enumeration.
            unsafe { (*(windows as *mut Vec<HWND>)).push(window) };
        }
        1
    }
    let mut windows: Vec<HWND> = Vec::new();
    // SAFETY: enumerates this thread's own top-level windows into a local list.
    unsafe {
        EnumThreadWindows(
            GetCurrentThreadId(),
            Some(add),
            core::ptr::from_mut(&mut windows) as isize,
        )
    };
    windows
}

#[link(name = "ole32")]
unsafe extern "system" {
    fn CoRegisterMessageFilter(
        filter: *mut core::ffi::c_void,
        previous: *mut *mut core::ffi::c_void,
    ) -> i32;
}

/// Calls IUnknown::Release.
///
/// # Safety
/// `pointer` is a live COM interface with a reference the caller owns.
unsafe fn com_release(pointer: *mut core::ffi::c_void) {
    type Release = unsafe extern "system" fn(*mut core::ffi::c_void) -> u32;
    // SAFETY: slot 2 of a live interface's vtable is Release.
    unsafe {
        let vtable = *(pointer as *const *const Release);
        (*vtable.add(2))(pointer);
    }
}

const SERVERCALL_ISHANDLED: u32 = 0;
const SERVERCALL_RETRYLATER: u32 = 2;
/// The file `CALCVBA_XLL_FILTER_LOG` names, where the stopped filter logs each incoming call.
const FILTER_LOG_VARIABLE: &str = "CALCVBA_XLL_FILTER_LOG";
const PENDINGMSG_WAITDEFPROCESS: u32 = 2;
const S_OK: i32 = 0;
const E_POINTER: i32 = 0x8000_4003_u32 as i32;
const E_NOINTERFACE: i32 = 0x8000_4002_u32 as i32;
const IID_IUNKNOWN: GUID = GUID::from_u128(0x0000_0000_0000_0000_c000_0000_0000_0046);
const IID_IMESSAGEFILTER: GUID = GUID::from_u128(0x0000_0016_0000_0000_c000_0000_0000_0046);

/// `IMessageFilter`'s vtable.
#[repr(C)]
struct FilterVtable {
    query_interface: unsafe extern "system" fn(
        *mut core::ffi::c_void,
        *const GUID,
        *mut *mut core::ffi::c_void,
    ) -> i32,
    add_ref: unsafe extern "system" fn(*mut core::ffi::c_void) -> u32,
    release: unsafe extern "system" fn(*mut core::ffi::c_void) -> u32,
    handle_in_coming_call: unsafe extern "system" fn(
        *mut core::ffi::c_void,
        u32,
        isize,
        u32,
        *const core::ffi::c_void,
    ) -> u32,
    retry_rejected_call: unsafe extern "system" fn(*mut core::ffi::c_void, isize, u32, u32) -> u32,
    message_pending: unsafe extern "system" fn(*mut core::ffi::c_void, isize, u32, u32) -> u32,
}

/// The message filter registered while a worksheet function is stopped: a static object.
#[repr(C)]
struct StoppedFilter {
    vtable: &'static FilterVtable,
}

// SAFETY: the filter holds only a static vtable; COM calls it on the thread that registered it.
unsafe impl Sync for StoppedFilter {}

static STOPPED_FILTER: StoppedFilter = StoppedFilter {
    vtable: &FilterVtable {
        query_interface: filter_query_interface,
        add_ref: filter_add_ref,
        release: filter_add_ref,
        handle_in_coming_call: filter_handle_in_coming_call,
        retry_rejected_call: filter_retry_rejected_call,
        message_pending: filter_message_pending,
    },
};

thread_local! {
    /// The filter the stopped call replaced (Excel's), for our own outgoing calls.
    static PREVIOUS_FILTER: Cell<*mut core::ffi::c_void> = const { Cell::new(core::ptr::null_mut()) };
}

unsafe extern "system" fn filter_query_interface(
    this: *mut core::ffi::c_void,
    iid: *const GUID,
    out: *mut *mut core::ffi::c_void,
) -> i32 {
    if out.is_null() || iid.is_null() {
        return E_POINTER;
    }
    // SAFETY: COM passes a live IID and a writable out slot.
    unsafe {
        let iid = &*iid;
        let known = [IID_IUNKNOWN, IID_IMESSAGEFILTER].iter().any(|known| {
            known.data1 == iid.data1
                && known.data2 == iid.data2
                && known.data3 == iid.data3
                && known.data4 == iid.data4
        });
        if known {
            *out = this;
            S_OK
        } else {
            *out = core::ptr::null_mut();
            E_NOINTERFACE
        }
    }
}

/// A static object: every reference count is 1.
unsafe extern "system" fn filter_add_ref(_this: *mut core::ffi::c_void) -> u32 {
    1
}

/// `INTERFACEINFO`: the object, interface and method an incoming call is for.
#[repr(C)]
struct InterfaceInfo {
    object: *mut core::ffi::c_void,
    iid: GUID,
    method: u16,
}

/// An incoming call runs when it reads or selects through an accessibility interface, and
/// otherwise waits until the stop ends: the caller gets `RPC_E_CALL_REJECTED` unless its own
/// filter retries ([`incoming_call`]). COM delivers asynchronous calls whatever the answer.
unsafe extern "system" fn filter_handle_in_coming_call(
    _this: *mut core::ffi::c_void,
    call_type: u32,
    _caller: isize,
    tick_count: u32,
    interface: *const core::ffi::c_void,
) -> u32 {
    // SAFETY: COM passes null (a DDE call) or a live INTERFACEINFO for the call.
    let info = unsafe { interface.cast::<InterfaceInfo>().as_ref() };
    let iid = info.map(|info| {
        (u128::from(info.iid.data1) << 96)
            | (u128::from(info.iid.data2) << 80)
            | (u128::from(info.iid.data3) << 64)
            | u128::from(u64::from_be_bytes(info.iid.data4))
    });
    let method = info.map(|info| info.method).unwrap_or(0);
    let answer = incoming_call(iid, method);
    if let Some(path) = std::env::var_os(FILTER_LOG_VARIABLE) {
        let line = format!(
            "{tick_count}\tcall type {call_type}\t{}\t{}\tmethod {method}\t{answer:?}\n",
            iid.map(iid_text).unwrap_or_else(|| "(no interface)".into()),
            iid.and_then(interface_name).unwrap_or("-"),
        );
        use std::io::Write as _;
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = file.write_all(line.as_bytes());
        }
    }
    match answer {
        Incoming::Handled => SERVERCALL_ISHANDLED,
        Incoming::RetryLater => SERVERCALL_RETRYLATER,
    }
}

/// An outgoing call from VBA run at the stop (an Immediate line) that its callee rejected:
/// as the replaced filter says, else cancel it.
unsafe extern "system" fn filter_retry_rejected_call(
    _this: *mut core::ffi::c_void,
    callee: isize,
    tick_count: u32,
    reject_type: u32,
) -> u32 {
    let previous = PREVIOUS_FILTER.with(Cell::get);
    if previous.is_null() {
        return u32::MAX;
    }
    // SAFETY: the replaced filter, alive while this one is registered (FILTER holds it).
    unsafe {
        let vtable = *(previous as *const *const FilterVtable);
        ((*vtable).retry_rejected_call)(previous, callee, tick_count, reject_type)
    }
}

/// A message arriving while VBA run at the stop waits on an outgoing call: as the replaced
/// filter says, else Windows' default.
unsafe extern "system" fn filter_message_pending(
    _this: *mut core::ffi::c_void,
    callee: isize,
    tick_count: u32,
    pending_type: u32,
) -> u32 {
    let previous = PREVIOUS_FILTER.with(Cell::get);
    if previous.is_null() {
        return PENDINGMSG_WAITDEFPROCESS;
    }
    // SAFETY: as in `filter_retry_rejected_call`.
    unsafe {
        let vtable = *(previous as *const *const FilterVtable);
        ((*vtable).message_pending)(previous, callee, tick_count, pending_type)
    }
}

/// A message-only window on the calculation thread: the agent's transport threads post its
/// wake-up there, and its window procedure lets the agent answer while no VBA runs.
struct WakeWindow {
    /// 0 once the window is going: a transport thread must not post to a handle that Windows
    /// may give to another window.
    window: Arc<Mutex<isize>>,
    posted: Arc<AtomicBool>,
}

thread_local! {
    /// The wake-up is posted at most once until the window procedure takes it.
    static WAKE_POSTED: RefCell<Option<Arc<AtomicBool>>> = const { RefCell::new(None) };
}

impl WakeWindow {
    fn create() -> Result<Self, String> {
        let class: Vec<u16> = "CalcVBAXllWake\0".encode_utf16().collect();
        // SAFETY: this DLL's module handle from one of its own functions; a window class of
        // that module and a message-only window of this thread.
        unsafe {
            let mut module = core::ptr::null_mut();
            if GetModuleHandleExW(
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS
                    | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                wake_procedure as *const () as *const u16,
                &mut module,
            ) == 0
            {
                return Err("GetModuleHandleExW failed".into());
            }
            let mut description: WNDCLASSW = core::mem::zeroed();
            description.lpfnWndProc = Some(wake_procedure);
            description.hInstance = module;
            description.lpszClassName = class.as_ptr();
            // A second registration (the XLL opened again) fails with the class still there.
            RegisterClassW(&description);
            let window = CreateWindowExW(
                0,
                class.as_ptr(),
                core::ptr::null(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                core::ptr::null_mut(),
                module,
                core::ptr::null(),
            );
            if window.is_null() {
                return Err("CreateWindowExW failed".into());
            }
            let posted = Arc::new(AtomicBool::new(false));
            WAKE_POSTED.with(|slot| *slot.borrow_mut() = Some(Arc::clone(&posted)));
            Ok(Self {
                window: Arc::new(Mutex::new(window as isize)),
                posted,
            })
        }
    }

    /// The wake-up for the agent's transport threads.
    fn waker(&self) -> Arc<dyn Fn() + Send + Sync> {
        let window = Arc::clone(&self.window);
        let posted = Arc::clone(&self.posted);
        Arc::new(move || {
            // Held over the post, so the window is not destroyed in between.
            let window = window.lock().unwrap_or_else(PoisonError::into_inner);
            if *window != 0
                && !posted.swap(true, Ordering::AcqRel)
                // SAFETY: posting to a live window is allowed from any thread.
                && unsafe { PostMessageW(*window as HWND, WM_CALCVBA_WAKE, 0, 0) } == 0
            {
                // Nothing will take this wake-up (a full queue): the next one tries again.
                posted.store(false, Ordering::Release);
            }
        })
    }
}

impl Drop for WakeWindow {
    fn drop(&mut self) {
        WAKE_POSTED.with(|slot| slot.borrow_mut().take());
        let window =
            std::mem::take(&mut *self.window.lock().unwrap_or_else(PoisonError::into_inner));
        // SAFETY: this thread's own window.
        unsafe { DestroyWindow(window as HWND) };
    }
}

/// The wake-up's window procedure: let the agent answer the IDE while no VBA runs (while a
/// call runs or is stopped the agent answers there, and this does nothing).
unsafe extern "system" fn wake_procedure(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_CALCVBA_WAKE {
        WAKE_POSTED.with(|slot| {
            if let Some(posted) = slot.borrow().as_ref() {
                posted.store(false, Ordering::Release);
            }
        });
        let host = LOADED.with(|loaded| loaded.try_borrow().ok().and_then(|l| l.host.clone()));
        if let Some(host) = host {
            host.idle();
        }
        return 0;
    }
    // SAFETY: every other message goes to the default procedure.
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

/// The hosting Excel's `Application`, from its main window (one owned reference).
fn host_application() -> Result<Dispatch, (i32, String)> {
    let Some(oper) = excel(XL_GET_HWND, &mut []) else {
        return Err(failure("xlGetHwnd failed"));
    };
    let mut main = (oper.val[0] as u32 as usize) as HWND;
    if main.is_null() {
        // The XLMAIN window of this thread: Excel's main thread runs the add-in.
        main = *main_windows().first().ok_or_else(|| {
            failure(format!(
                "xlGetHwnd gave no window (xltype {:#x}) and this thread has no XLMAIN",
                oper.xltype
            ))
        })?;
    }
    // SAFETY: plain window lookups and an accessibility query on Excel's own windows; the
    // returned IDispatch carries one reference, which the Dispatch takes over.
    unsafe {
        // The first EXCEL7 (workbook window) anywhere under the main window.
        unsafe extern "system" fn find(window: HWND, found: isize) -> i32 {
            let mut class = [0u16; 16];
            // SAFETY: a live child window and a bounded buffer.
            let len = unsafe { GetClassNameW(window, class.as_mut_ptr(), class.len() as i32) };
            if String::from_utf16_lossy(&class[..len.max(0) as usize]) == "EXCEL7" {
                // SAFETY: `found` is the caller's HWND slot for the enumeration.
                unsafe { *(found as *mut HWND) = window };
                return 0;
            }
            1
        }
        let mut book: HWND = core::ptr::null_mut();
        EnumChildWindows(main, Some(find), core::ptr::from_mut(&mut book) as isize);
        if book.is_null() {
            let mut class = [0u16; 32];
            let len = GetClassNameW(main, class.as_mut_ptr(), class.len() as i32);
            return Err(failure(format!(
                "no EXCEL7 window under {:?} ({}): open a workbook window first",
                main,
                String::from_utf16_lossy(&class[..len.max(0) as usize])
            )));
        }
        let mut window: *mut core::ffi::c_void = core::ptr::null_mut();
        if AccessibleObjectFromWindow(book, OBJID_NATIVEOM as u32, &IID_IDISPATCH, &mut window) < 0
            || window.is_null()
        {
            return Err(failure("AccessibleObjectFromWindow failed"));
        }
        let window = Dispatch(window);
        property(&window, "Application")
    }
}

fn w(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

/// The sheet of the reference `oper`, `[Book1]Sheet1`, from `xlSheetNm` (the calling sheet for
/// an `xltypeSRef`).
fn sheet_name(oper: &Xloper12) -> Option<String> {
    let mut oper = *oper;
    let mut name = excel(XL_SHEET_NM, &mut [&mut oper])?;
    // SAFETY: Excel's result, a string when it succeeded.
    let text = (name.kind() == XLTYPE_STR).then(|| unsafe { oper_text(&name) });
    let _ = excel(XL_FREE, &mut [&mut name]);
    text
}

/// Excel's Range for a reference argument, which VBA gets for it (bd-ucdvc):
/// `Application.Workbooks(book).Sheets(sheet).Range(address)` through the object model, in
/// process on the calculation thread.
fn range(reference: &XlReference) -> Option<calcvba_runtime::Variant> {
    let (book, sheet) = reference.workbook_and_sheet()?;
    let application = host_application().ok()?;
    let workbooks = property(&application, "Workbooks").ok()?;
    let workbook = get(&workbooks, "Item", Some(book)).ok()?;
    let sheets = property(&workbook, "Sheets").ok()?;
    let sheet = get(&sheets, "Item", Some(sheet)).ok()?;
    let range = get(&sheet, "Range", Some(&reference.address())).ok()?;
    // SAFETY: one retained IDispatch reference, which the ObjectRef takes over.
    let object = unsafe {
        calcvba_runtime::object_ref::ObjectRef::from_raw_iunknown_owned(range.retained().cast())
    }?;
    Some(calcvba_runtime::Variant::from_object_ref(object))
}

/// `object.name` (a property get returning an object), with one owned reference.
fn property(object: &Dispatch, name: &str) -> Result<Dispatch, (i32, String)> {
    get(object, name, None)
}

/// `object.name(argument)` (a property get or method returning an object; `argument` a
/// string), with one owned reference.
fn get(object: &Dispatch, name: &str, argument: Option<&str>) -> Result<Dispatch, (i32, String)> {
    type GetIdsOfNames = unsafe extern "system" fn(
        *mut core::ffi::c_void,
        *const GUID,
        *const *const u16,
        u32,
        u32,
        *mut i32,
    ) -> i32;
    type Invoke = unsafe extern "system" fn(
        *mut core::ffi::c_void,
        i32,
        *const GUID,
        u32,
        u16,
        *mut [usize; 4],
        *mut VARIANT,
        *mut core::ffi::c_void,
        *mut u32,
    ) -> i32;
    let wide = w(name);
    let names = [wide.as_ptr()];
    let mut id = 0;
    let null_iid = GUID::from_u128(0);
    // SAFETY: IDispatch slots 5 (GetIDsOfNames) and 6 (Invoke) of a live interface; DISPPARAMS
    // is empty and the result VARIANT is ours, moved into a Dispatch when it holds an object.
    unsafe {
        let vtable = *(object.0 as *const *const usize);
        let get_ids: GetIdsOfNames = core::mem::transmute(*vtable.add(5));
        let invoke: Invoke = core::mem::transmute(*vtable.add(6));
        if get_ids(object.0, &null_iid, names.as_ptr(), 1, 0, &mut id) < 0 {
            return Err(failure(format!("no `{name}` member")));
        }
        // One VT_BSTR argument, or none.
        let text = argument.map(w);
        let bstr = text
            .as_ref()
            .map_or(core::ptr::null(), |text| SysAllocString(text.as_ptr()));
        let mut variant: VARIANT = core::mem::zeroed();
        variant.Anonymous.Anonymous.vt = VT_BSTR;
        variant.Anonymous.Anonymous.Anonymous.bstrVal = bstr;
        // DISPPARAMS: rgvarg, rgdispidNamedArgs, cArgs and cNamedArgs.
        let mut params = [0usize; 4];
        if argument.is_some() {
            params[0] = (&raw mut variant) as usize;
            params[2] = 1;
        }
        let mut result: VARIANT = core::mem::zeroed();
        let hr = invoke(
            object.0,
            id,
            &null_iid,
            0,
            // DISPATCH_PROPERTYGET, and DISPATCH_METHOD for a member that takes an argument.
            if argument.is_some() { 3 } else { 2 },
            &mut params,
            &mut result,
            core::ptr::null_mut(),
            core::ptr::null_mut(),
        );
        if !bstr.is_null() {
            SysFreeString(bstr);
        }
        let vt = result.Anonymous.Anonymous.vt;
        let pointer = result.Anonymous.Anonymous.Anonymous.pdispVal;
        if hr < 0 || vt != VT_DISPATCH || pointer.is_null() {
            // Whatever else came is ours to release.
            VariantClear(&mut result);
            return Err(failure(format!("`{name}` returned no object (hr {hr:#x})")));
        }
        Ok(Dispatch(pointer))
    }
}

/// `CALCVBA.RUN(source, module, entry, backend)`: the result text, or `#ERROR: …`.
///
/// # Safety
/// The arguments are live XLOPER12s from Excel.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn calcvba_xll_run(
    source: *const Xloper12,
    module: *const Xloper12,
    entry: *const Xloper12,
    backend: *const Xloper12,
) -> *mut Xloper12 {
    // SAFETY: Excel's live arguments.
    let (source, module, entry_name, backend) = unsafe {
        (
            oper_text(source),
            oper_text(module),
            oper_text(entry),
            oper_number(backend).unwrap_or(0.0),
        )
    };
    let text = match run_source(&source, &module, &entry_name, backend == 1.0) {
        Ok(text) => text,
        Err((number, description)) => format!("#ERROR {number}: {description}"),
    };
    RESULT.with(|result| {
        let mut result = result.borrow_mut();
        *result = XlString::new(&text);
        let oper = result.oper();
        RESULT_OPER.with(|slot| {
            *slot.borrow_mut() = oper;
            slot.as_ptr()
        })
    })
}

fn run_source(
    source: &str,
    module: &str,
    entry_name: &str,
    jit: bool,
) -> Result<String, (i32, String)> {
    let mut engine = Engine::new(if jit {
        HostConfig::jit()
    } else {
        HostConfig::vm3()
    });
    engine.set_host_policy(HostPolicy::native());
    let application = host_application()?;
    register(&engine, EXCEL_GLOBAL, &application)?;
    let entry = Entry {
        modules: vec![sym::ModuleUnit {
            module_name: module.to_string(),
            module_kind: sym::ModuleKind::Procedural,
            attributes: sym::ModuleAttributes::named(module),
            source: source.to_string(),
        }],
        references: vec![sym::ProjectReference::TypeLibrary {
            name: "Excel".into(),
            guid: Some(EXCEL_LIBID.into()),
            version_major: Some(1),
            version_minor: Some(9),
            lcid: Some(0),
            import_lib: None,
        }],
        app_objects: vec![(EXCEL_GLOBAL.into(), application)],
        documents: Vec::new(),
        engine: Some((engine, jit)),
        error: (0, String::new()),
    };
    let value = run(&entry, module, entry_name)?;
    Ok(value
        .as_bstr()
        .map(|text| text.to_string())
        .unwrap_or_else(|| format!("{value:?}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hwnd_request_is_xl_get_hwnd_not_xl_enable_xl_msgs() {
        // xlcall.h: xlGetHwnd is 8 | xlSpecial, xlEnableXLMsgs is 10 | xlSpecial.
        assert_eq!(XL_GET_HWND, 0x4008);
        assert_eq!(XL_GET_NAME, 0x4009);
        // xlfUnregister is 201, xlfSetName 88.
        assert_eq!(XLF_UNREGISTER, 201);
        assert_eq!(XLF_SET_NAME, 88);
    }

    #[test]
    fn a_registration_error_result_is_a_failure() {
        let id = Xloper12::number(3.0);
        let error = Xloper12::error(42);
        assert!(register_succeeded(&id));
        assert!(!register_succeeded(&error));
    }

    #[test]
    fn a_string_oper_without_a_buffer_reads_as_empty() {
        let null_string = Xloper12 {
            val: [0; 3],
            xltype: XLTYPE_STR,
        };
        // SAFETY: a string XLOPER12 with no buffer, a null argument, and a live one.
        unsafe {
            assert_eq!(oper_text(&null_string), "");
            assert_eq!(oper_text(core::ptr::null()), "");
            let mut text = XlString::new("abc");
            let oper = text.oper();
            assert_eq!(oper_text(&oper), "abc");
        }
    }

    #[test]
    fn every_slot_is_exported_under_its_registered_name() {
        assert_eq!(SLOTS.len(), 1024);
        for (index, name) in SLOTS.iter().enumerate() {
            assert_eq!(*name, format!("calcvba_udf_{index}"));
        }
    }
}
