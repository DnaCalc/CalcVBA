//! The VM3 debug runtime over debug compilations: stops at statement entries, stepping by
//! activation, breakpoints, `Stop`, pause requests and raw frame reads.

use std::collections::BTreeMap;

use calcvba_bind::{bind_program, bind_program_with_source_map};
use calcvba_hal::HostPolicy;
use calcvba_hal::adapters::null::NullHostServices;
use calcvba_ir::elaborate::{ElaborateOptions, elaborate, elaborate_with_source_map};
use calcvba_ir::source_map::{SourceMap, SourceSlot};
use calcvba_ir::{CalcProgram, FuncId};
use calcvba_runtime::Variant;
use calcvba_symbol::manifest::{
    ModuleAttributes, ModuleKind, ModuleUnit, ProjectKind, SymbolProjectManifest,
};
use calcvba_symbol::provider::TypeLibResolver;
use calcvba_vm3::Vm3;
use calcvba_vm3::debug::{
    CodeLocation, DebugFrame, DebugOutcome, DebugResume, DebugStep, DebugStop, ErrorTrapping,
    StopReason,
};

pub(super) struct NullTypeLibs;

impl TypeLibResolver for NullTypeLibs {
    /// These hosts make no COM object, so the Dictionary is the engine's on Windows too.
    fn dictionary_source(&self) -> calcvba_symbol::DictionarySource {
        calcvba_symbol::DictionarySource::Engine
    }
    fn resolve(
        &self,
        _request: &calcvba_com::TypeLibResolveRequest,
    ) -> Option<calcvba_com::TypeLibMetadataBlob> {
        None
    }
}

pub(super) fn manifest(modules: &[(&str, ModuleKind, &str)]) -> SymbolProjectManifest {
    SymbolProjectManifest {
        project_name: "Proj".into(),
        project_kind: ProjectKind::Source,
        modules: modules
            .iter()
            .map(|(name, kind, source)| ModuleUnit {
                module_name: (*name).into(),
                module_kind: *kind,
                attributes: ModuleAttributes::named(*name),
                source: (*source).into(),
            })
            .collect(),
        references: Vec::new(),
        reference_projects: Vec::new(),
        conditional_constants: BTreeMap::new(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    }
}

pub(super) struct Compiled {
    pub(super) program: CalcProgram,
    pub(super) map: SourceMap,
    pub(super) sources: Vec<String>,
    pub(super) manifest: SymbolProjectManifest,
}

pub(super) fn compile(modules: &[(&str, ModuleKind, &str)]) -> Compiled {
    let manifest = manifest(modules);
    let core = bind_program_with_source_map(&manifest, &NullTypeLibs).expect("bind");
    let (program, map) =
        elaborate_with_source_map(&core, &ElaborateOptions::default()).expect("elaborate");
    Compiled {
        program,
        map: map.expect("source map"),
        sources: modules.iter().map(|(_, _, s)| s.to_string()).collect(),
        manifest,
    }
}

pub(super) fn module(source: &str) -> Compiled {
    compile(&[("Mod1", ModuleKind::Procedural, source)])
}

impl Compiled {
    pub(super) fn func(&self, name: &str) -> FuncId {
        FuncId(
            self.program
                .funcs
                .iter()
                .position(|f| f.name.eq_ignore_ascii_case(name))
                .unwrap_or_else(|| panic!("function {name}")),
        )
    }

    /// The text of the statement whose code `at` holds.
    pub(super) fn text(&self, at: CodeLocation) -> String {
        let statement = self
            .map
            .statement_of_block(at.func, at.block)
            .and_then(|at| self.map.statement(at))
            .unwrap_or_else(|| panic!("no statement at {at:?}"));
        let source = &self.sources[statement.span.module as usize];
        source[statement.span.start as usize..statement.span.end as usize].to_string()
    }

    /// The statement text a stop parked at; it must be a statement entry.
    pub(super) fn stop_text(&self, stop: &DebugStop) -> String {
        assert!(
            self.map
                .statement_entered_at(stop.at.func, stop.at.block)
                .is_some(),
            "{stop:?} is not a statement entry"
        );
        self.text(stop.at)
    }

    pub(super) fn slot(&self, func: FuncId, name: &str) -> SourceSlot {
        self.map
            .func(func)
            .unwrap()
            .proc
            .variables
            .iter()
            .find(|v| v.name.eq_ignore_ascii_case(name))
            .unwrap_or_else(|| panic!("variable {name}"))
            .slot
    }

    pub(super) fn breakpoint(&self, func: &str, text: &str) -> CodeLocation {
        let func = self.func(func);
        let statement = self
            .map
            .func(func)
            .unwrap()
            .statements
            .iter()
            .find(|s| {
                &self.sources[s.span.module as usize][s.span.start as usize..s.span.end as usize]
                    == text
            })
            .unwrap_or_else(|| panic!("statement {text}"));
        CodeLocation {
            unit: 0,
            func,
            block: statement.entry,
        }
    }
}

pub(super) fn stopped(outcome: DebugOutcome) -> DebugStop {
    match outcome {
        DebugOutcome::Stopped(stop) => stop,
        DebugOutcome::Finished(value) => panic!("finished with {value:?}"),
    }
}

pub(super) fn finished(outcome: DebugOutcome) -> Variant {
    match outcome {
        DebugOutcome::Finished(value) => value,
        DebugOutcome::Stopped(stop) => panic!("stopped at {stop:?}"),
    }
}

pub(super) fn read(
    vm: &Vm3<'_>,
    compiled: &Compiled,
    frame: &DebugFrame,
    name: &str,
) -> Option<Variant> {
    match compiled.slot(frame.at.func, name) {
        SourceSlot::Local(local) => vm.debug_local(frame, local).cloned(),
        SourceSlot::Global(global) => vm.debug_global(frame.at.unit, global).cloned(),
    }
}

pub(super) fn long(value: Option<Variant>) -> i32 {
    value.and_then(|v| v.as_i32()).expect("a Long")
}

const CALLS: &str = "Sub Main()\r\n    Dim r As Long\r\n    r = 3\r\n    r = Twice(r) + Twice(1)\r\n    r = r + 1\r\nEnd Sub\r\nFunction Twice(ByVal v As Long) As Long\r\n    Twice = v * 2\r\nEnd Function\r\n";

#[test]
fn step_into_visits_every_statement_including_each_call() {
    let compiled = module(CALLS);
    let host = NullHostServices::new(HostPolicy::default());
    let mut vm = Vm3::link(&[&compiled.program], &host).unwrap();
    vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
    let main = compiled.func("Main");
    let mut stop = stopped(vm.debug_call(0, main, Vec::new(), DebugStep::Into).unwrap());
    let mut seen = Vec::new();
    let mut activations = Vec::new();
    loop {
        assert_eq!(stop.reason, StopReason::Step);
        seen.push(compiled.stop_text(&stop));
        let frames = vm.debug_frames();
        activations.push(frames[0].activation);
        if frames.len() == 2 {
            assert_eq!(compiled.text(frames[1].at), "r = Twice(r) + Twice(1)");
        }
        match vm.debug_resume(DebugStep::Into).unwrap() {
            DebugOutcome::Stopped(next) => stop = next,
            DebugOutcome::Finished(_) => break,
        }
    }
    assert_eq!(
        seen,
        [
            "Sub Main()",
            "r = 3",
            "r = Twice(r) + Twice(1)",
            "Function Twice(ByVal v As Long) As Long",
            "Twice = v * 2",
            "End Function",
            "Function Twice(ByVal v As Long) As Long",
            "Twice = v * 2",
            "End Function",
            "r = r + 1",
            "End Sub"
        ]
    );
    // The two calls are separate activations; Main keeps its own.
    assert_ne!(activations[3], activations[6]);
    assert_eq!(activations[0], activations[9]);
    assert!(vm.debug_stopped().is_none());
}

#[test]
fn step_over_and_out_wait_for_the_selected_activation_or_a_live_caller() {
    let compiled = module(CALLS);
    let host = NullHostServices::new(HostPolicy::default());
    let mut vm = Vm3::link(&[&compiled.program], &host).unwrap();
    vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
    let main = compiled.func("Main");
    let stop = stopped(vm.debug_call(0, main, Vec::new(), DebugStep::Into).unwrap());
    assert_eq!(compiled.stop_text(&stop), "Sub Main()");
    let mut over = Vec::new();
    while let DebugOutcome::Stopped(stop) = vm.debug_resume(DebugStep::Over).unwrap() {
        over.push(compiled.stop_text(&stop));
    }
    assert_eq!(
        over,
        ["r = 3", "r = Twice(r) + Twice(1)", "r = r + 1", "End Sub"]
    );

    // Out of the first Twice: the sibling call Twice(1) is not a live caller.
    stopped(vm.debug_call(0, main, Vec::new(), DebugStep::Into).unwrap());
    for _ in 0..3 {
        stopped(vm.debug_resume(DebugStep::Into).unwrap());
    }
    let inside = stopped(vm.debug_resume(DebugStep::Into).unwrap());
    assert_eq!(compiled.stop_text(&inside), "Twice = v * 2");
    let stop = stopped(vm.debug_resume(DebugStep::Out).unwrap());
    assert_eq!(compiled.stop_text(&stop), "r = r + 1");
    assert_eq!(vm.debug_frames().len(), 1);
    // Out of the outermost activation runs to the end.
    finished(vm.debug_resume(DebugStep::Out).unwrap());
}

#[test]
fn stepping_over_a_recursive_call_stays_in_the_same_activation() {
    let source = "Function Fact(ByVal n As Long) As Long\r\n    If n <= 1 Then\r\n        Fact = 1\r\n    Else\r\n        Fact = n * Fact(n - 1)\r\n    End If\r\nEnd Function\r\n";
    let compiled = module(source);
    let host = NullHostServices::new(HostPolicy::default());
    let mut vm = Vm3::link(&[&compiled.program], &host).unwrap();
    vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
    let fact = compiled.func("Fact");
    let args = || vec![Variant::from_i32(3)];
    let stop = stopped(vm.debug_call(0, fact, args(), DebugStep::Into).unwrap());
    assert_eq!(
        compiled.stop_text(&stop),
        "Function Fact(ByVal n As Long) As Long"
    );
    let mut over = Vec::new();
    let value = loop {
        match vm.debug_resume(DebugStep::Over).unwrap() {
            DebugOutcome::Stopped(stop) => over.push(compiled.stop_text(&stop)),
            DebugOutcome::Finished(value) => break value,
        }
    };
    assert_eq!(
        over,
        [
            "If n <= 1 Then",
            "Else",
            "Fact = n * Fact(n - 1)",
            "End If",
            "End Function"
        ]
    );
    assert_eq!(value.as_i32(), Some(6));

    // Into the recursion: each level is its own frame with its own n.
    stopped(vm.debug_call(0, fact, args(), DebugStep::Into).unwrap());
    for _ in 0..4 {
        stopped(vm.debug_resume(DebugStep::Into).unwrap());
    }
    let stop = stopped(vm.debug_resume(DebugStep::Into).unwrap());
    assert_eq!(compiled.stop_text(&stop), "If n <= 1 Then");
    let frames = vm.debug_frames();
    assert_eq!(frames.len(), 2);
    assert_eq!(long(read(&vm, &compiled, &frames[0], "n")), 2);
    assert_eq!(long(read(&vm, &compiled, &frames[1], "n")), 3);
    assert_eq!(compiled.text(frames[1].at), "Fact = n * Fact(n - 1)");
    // Out of the n = 2 level lands on the n = 3 level's next line after its call returns.
    let stop = stopped(vm.debug_resume(DebugStep::Out).unwrap());
    assert_eq!(compiled.stop_text(&stop), "End If");
    assert_eq!(long(read(&vm, &compiled, &vm.debug_frames()[0], "n")), 3);
    let value = finished(vm.debug_resume(DebugStep::Continue).unwrap());
    assert_eq!(value.as_i32(), Some(6));
}

#[test]
fn breakpoints_stop_each_time_their_statement_is_entered() {
    let compiled = module(CALLS);
    let host = NullHostServices::new(HostPolicy::default());
    let mut vm = Vm3::link(&[&compiled.program], &host).unwrap();
    vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
    let inside = compiled.breakpoint("Twice", "Twice = v * 2");
    assert!(vm.set_breakpoint(inside));
    let main = compiled.func("Main");
    // The entry block holds no statement, so it takes no breakpoint.
    assert!(!vm.set_breakpoint(CodeLocation {
        unit: 0,
        func: main,
        block: calcvba_ir::BlockId(0)
    }));
    let mut values = Vec::new();
    let mut outcome = vm
        .debug_call(0, main, Vec::new(), DebugStep::Continue)
        .unwrap();
    while let DebugOutcome::Stopped(stop) = outcome {
        assert_eq!(stop.reason, StopReason::Breakpoint);
        assert_eq!(stop.at, inside);
        let frames = vm.debug_frames();
        values.push(long(read(&vm, &compiled, &frames[0], "v")));
        outcome = vm.debug_resume(DebugStep::Continue).unwrap();
    }
    assert_eq!(values, [3, 1]);
    assert!(vm.clear_breakpoint(inside));
    finished(
        vm.debug_call(0, main, Vec::new(), DebugStep::Continue)
            .unwrap(),
    );
}

#[test]
fn stop_statements_break_under_the_debugger_and_do_nothing_otherwise() {
    let source = "Function WithStop() As Long\r\n    Dim a As Long\r\n    a = 1\r\n    Stop\r\n    a = a + 1\r\n    WithStop = a\r\nEnd Function\r\n";
    let compiled = module(source);
    let host = NullHostServices::new(HostPolicy::default());
    let mut vm = Vm3::link(&[&compiled.program], &host).unwrap();
    vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
    let func = compiled.func("WithStop");
    let stop = stopped(
        vm.debug_call(0, func, Vec::new(), DebugStep::Continue)
            .unwrap(),
    );
    assert_eq!(stop.reason, StopReason::StopStatement);
    assert_eq!(compiled.stop_text(&stop), "Stop");
    let frame = vm.debug_frames()[0];
    assert_eq!(long(read(&vm, &compiled, &frame, "a")), 1);
    let value = finished(vm.debug_resume(DebugStep::Continue).unwrap());
    assert_eq!(value.as_i32(), Some(2));

    // An ordinary compilation drops Stop and runs through.
    let ordinary = elaborate(
        &bind_program(
            &manifest(&[("Mod1", ModuleKind::Procedural, source)]),
            &NullTypeLibs,
        )
        .unwrap(),
    )
    .unwrap();
    let mut vm = Vm3::link(&[&ordinary], &host).unwrap();
    let value = vm.invoke_function_values(func, Vec::new()).unwrap();
    assert_eq!(value.as_i32(), Some(2));
}

#[test]
#[cfg_attr(target_family = "wasm", ignore = "needs a thread")]
fn a_pause_request_from_another_thread_stops_a_running_loop() {
    let source = "Function Spin() As Long\r\n    Dim i As Long\r\n    Do While i >= 0\r\n        i = i + 1\r\n        If i > 2000000000 Then i = 0\r\n    Loop\r\n    Spin = i\r\nEnd Function\r\n";
    let compiled = module(source);
    let host = NullHostServices::new(HostPolicy::default());
    let mut vm = Vm3::link(&[&compiled.program], &host).unwrap();
    let pause = vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
    let requester = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(20));
        pause.request();
    });
    let func = compiled.func("Spin");
    let stop = stopped(
        vm.debug_call(0, func, Vec::new(), DebugStep::Continue)
            .unwrap(),
    );
    requester.join().unwrap();
    assert_eq!(stop.reason, StopReason::Pause);
    let text = compiled.stop_text(&stop);
    assert!(
        [
            "Do While i >= 0",
            "i = i + 1",
            "If i > 2000000000 Then",
            "i = 0",
            "Loop"
        ]
        .contains(&text.as_str()),
        "{text}"
    );
    let frame = vm.debug_frames()[0];
    assert!(long(read(&vm, &compiled, &frame, "i")) > 0);
    vm.debug_abandon();
    assert!(vm.debug_stopped().is_none());
    assert!(vm.debug_frames().is_empty());
}

#[test]
fn frame_reads_follow_byref_aliases_and_expire_on_resume() {
    let source = "Private total As Long\r\nSub Outer()\r\n    Dim s As String\r\n    s = \"abc\"\r\n    Inner s\r\n    Inner s\r\nEnd Sub\r\nSub Inner(ByRef t As String)\r\n    Static hits As Long\r\n    hits = hits + 1\r\n    total = total + 10\r\n    t = t & \"!\"\r\n    t = t & \"?\"\r\nEnd Sub\r\n";
    let compiled = module(source);
    let host = NullHostServices::new(HostPolicy::default());
    let mut vm = Vm3::link(&[&compiled.program], &host).unwrap();
    vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
    assert!(vm.set_breakpoint(compiled.breakpoint("Inner", "t = t & \"?\"")));
    let outer = compiled.func("Outer");
    stopped(
        vm.debug_call(0, outer, Vec::new(), DebugStep::Continue)
            .unwrap(),
    );
    let frames = vm.debug_frames();
    let string = |value: Option<Variant>| {
        String::from_utf16(&value.and_then(|v| v.string_units()).expect("a String")).unwrap()
    };
    assert_eq!(string(read(&vm, &compiled, &frames[0], "t")), "abc!");
    assert_eq!(string(read(&vm, &compiled, &frames[1], "s")), "abc!");
    assert_eq!(long(read(&vm, &compiled, &frames[0], "hits")), 1);
    let (_, total) = &compiled.map.module_variables[0];
    let SourceSlot::Global(total) = total.slot else {
        panic!()
    };
    assert_eq!(vm.debug_global(0, total).and_then(|v| v.as_i32()), Some(10));

    let old = frames[0];
    stopped(vm.debug_resume(DebugStep::Continue).unwrap());
    // A frame from the previous stop reads nothing, even at the same depth.
    assert!(vm.debug_local(&old, 0).is_none());
    let frames = vm.debug_frames();
    assert_eq!(string(read(&vm, &compiled, &frames[0], "t")), "abc!?!");
    assert_eq!(long(read(&vm, &compiled, &frames[0], "hits")), 2);
    finished(vm.debug_resume(DebugStep::Continue).unwrap());
    // No frame is left to read; the module's variables keep their values while no VBA runs,
    // where a watch with the module's context shows them (RUN-ON-WINDOWS Q7f).
    assert!(vm.debug_local(&frames[0], 0).is_none());
    assert_eq!(vm.debug_global(0, total).and_then(|v| v.as_i32()), Some(20));
}

#[test]
fn an_uncaught_error_ends_the_invocation_and_the_next_one_starts_clean() {
    let source =
        "Function Divide(ByVal d As Long) As Long\r\n    Divide = 10 \\ d\r\nEnd Function\r\n";
    let compiled = module(source);
    let host = NullHostServices::new(HostPolicy::default());
    let mut vm = Vm3::link(&[&compiled.program], &host).unwrap();
    vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
    let func = compiled.func("Divide");
    let err = vm
        .debug_call(0, func, vec![Variant::from_i32(0)], DebugStep::Continue)
        .unwrap_err();
    assert!(
        matches!(err, calcvba_vm3::Vm3Error::Fault(ref f) if f.code == 11),
        "{err:?}"
    );
    assert!(vm.debug_stopped().is_none());
    let value = finished(
        vm.debug_call(0, func, vec![Variant::from_i32(5)], DebugStep::Continue)
            .unwrap(),
    );
    assert_eq!(value.as_i32(), Some(2));
}

#[test]
fn a_breakpoint_in_a_class_method_stops_inside_the_method() {
    let class =
        "Public n As Long\r\nPublic Sub Add(ByVal by As Long)\r\n    n = n + by\r\nEnd Sub\r\n";
    let module_source = "Function UseClass() As Long\r\n    Dim c As Class1\r\n    Set c = New Class1\r\n    c.Add 2\r\n    UseClass = c.n\r\nEnd Function\r\n";
    let compiled = compile(&[
        ("Mod1", ModuleKind::Procedural, module_source),
        ("Class1", ModuleKind::Class, class),
    ]);
    let host = NullHostServices::new(HostPolicy::default());
    let mut vm = Vm3::link(&[&compiled.program], &host).unwrap();
    vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
    assert!(vm.set_breakpoint(compiled.breakpoint("Add", "n = n + by")));
    let func = compiled.func("UseClass");
    let stop = stopped(
        vm.debug_call(0, func, Vec::new(), DebugStep::Continue)
            .unwrap(),
    );
    assert_eq!(compiled.stop_text(&stop), "n = n + by");
    let frames = vm.debug_frames();
    assert_eq!(frames.len(), 2);
    assert_eq!(long(read(&vm, &compiled, &frames[0], "by")), 2);
    assert_eq!(compiled.text(frames[1].at), "c.Add 2");
    let value = finished(vm.debug_resume(DebugStep::Continue).unwrap());
    assert_eq!(value.as_i32(), Some(2));
}

pub(super) type Log = std::rc::Rc<std::cell::RefCell<Vec<String>>>;

/// An in-place front end: logs each stop's statement and its frame count, then answers with
/// the next scripted resume (`Continue` once the script runs out).
pub(super) struct ScriptedHost<'c> {
    compiled: &'c Compiled,
    log: Log,
    script: Vec<calcvba_vm3::debug::DebugResume>,
    attention_breakpoint: Option<CodeLocation>,
}

impl<'c> calcvba_vm3::debug::DebugHost<'c> for ScriptedHost<'c> {
    fn attention(&mut self, vm: &mut Vm3<'c>) -> bool {
        self.log.borrow_mut().push("attention".into());
        match self.attention_breakpoint.take() {
            Some(at) => {
                assert!(vm.set_breakpoint(at));
                false
            }
            None => true,
        }
    }

    fn stopped(&mut self, vm: &mut Vm3<'c>, stop: DebugStop) -> calcvba_vm3::debug::DebugResume {
        let frames = vm.debug_frames();
        assert_eq!(vm.debug_stopped(), Some(stop));
        assert_eq!(frames[0].at, stop.at);
        // An error stop shows the statement that raised; every other stop is at an entry.
        let (text, error) = if stop.reason == StopReason::Error {
            let fault = vm.debug_error().expect("an error stop's error");
            (self.compiled.text(stop.at), format!(" !{}", fault.code))
        } else {
            assert!(vm.debug_error().is_none());
            (self.compiled.stop_text(&stop), String::new())
        };
        self.log.borrow_mut().push(format!(
            "{:?} {text}{error} [{}]",
            stop.reason,
            frames.len()
        ));
        if self.script.is_empty() {
            calcvba_vm3::debug::DebugResume::Step(DebugStep::Continue)
        } else {
            self.script.remove(0)
        }
    }
}

pub(super) fn host<'c>(
    compiled: &'c Compiled,
    script: Vec<calcvba_vm3::debug::DebugResume>,
) -> (Box<ScriptedHost<'c>>, Log) {
    let log = Log::default();
    (
        Box::new(ScriptedHost {
            compiled,
            log: log.clone(),
            script,
            attention_breakpoint: None,
        }),
        log,
    )
}

#[test]
fn an_in_place_host_steps_through_an_ordinary_invocation() {
    use calcvba_vm3::debug::DebugResume::Step;
    let compiled = module(CALLS);
    let services = NullHostServices::new(HostPolicy::default());
    let mut vm = Vm3::link(&[&compiled.program], &services).unwrap();
    vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
    let (front, log) = host(
        &compiled,
        vec![
            Step(DebugStep::Into),
            Step(DebugStep::Into),
            Step(DebugStep::Out),
        ],
    );
    vm.set_debug_host(Some(front)).unwrap();
    assert!(vm.set_breakpoint(compiled.breakpoint("Main", "r = 3")));
    let main = compiled.func("Main");
    let value = vm.invoke_function_values(main, Vec::new()).unwrap();
    assert!(value.vtype() == calcvba_runtime::variant::VarType::Empty);
    assert_eq!(
        *log.borrow(),
        [
            "Breakpoint r = 3 [1]",
            "Step r = Twice(r) + Twice(1) [1]",
            "Step Function Twice(ByVal v As Long) As Long [2]",
            "Step r = r + 1 [1]",
        ]
    );
    // Outside a stop nothing reads.
    assert!(vm.debug_stopped().is_none());
    assert!(vm.debug_frames().is_empty());
}

#[test]
fn an_in_place_host_stops_inside_a_nested_dispatch_loop() {
    let class = "Public n As Long\r\nPrivate Sub Class_Initialize()\r\n    n = 40\r\nEnd Sub\r\n";
    let module_source = "Function Make() As Long\r\n    Dim c As Class1\r\n    Set c = New Class1\r\n    Make = c.n + 2\r\nEnd Function\r\n";
    let compiled = compile(&[
        ("Mod1", ModuleKind::Procedural, module_source),
        ("Class1", ModuleKind::Class, class),
    ]);
    let services = NullHostServices::new(HostPolicy::default());
    let mut vm = Vm3::link(&[&compiled.program], &services).unwrap();
    vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
    let (front, log) = host(&compiled, Vec::new());
    vm.set_debug_host(Some(front)).unwrap();
    assert!(vm.set_breakpoint(compiled.breakpoint("Class_Initialize", "n = 40")));
    let value = vm
        .invoke_function_values(compiled.func("Make"), Vec::new())
        .unwrap();
    assert_eq!(value.as_i32(), Some(42));
    assert_eq!(*log.borrow(), ["Breakpoint n = 40 [2]"]);
}

#[test]
fn terminating_from_an_in_place_stop_ends_the_run_as_end_does() {
    let source = "Public mark As Long\r\nSub Main()\r\n    mark = 1\r\n    mark = 2\r\n    mark = 3\r\nEnd Sub\r\n";
    let compiled = module(source);
    let services = NullHostServices::new(HostPolicy::default());
    let mut vm = Vm3::link(&[&compiled.program], &services).unwrap();
    vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
    let (front, log) = host(&compiled, vec![calcvba_vm3::debug::DebugResume::Terminate]);
    vm.set_debug_host(Some(front)).unwrap();
    assert!(vm.set_breakpoint(compiled.breakpoint("Main", "mark = 2")));
    vm.run_entry().unwrap();
    assert_eq!(*log.borrow(), ["Breakpoint mark = 2 [1]"]);
    assert_eq!(vm.slot(0).and_then(|v| v.as_i32()), Some(1));
    assert!(vm.debug_take_terminated());
    assert!(!vm.debug_take_terminated());
}

#[test]
fn terminating_at_a_stop_in_class_terminate_ends_the_releasing_macro() {
    // cvr1 finding 4: the drain that runs Class_Terminate must not swallow the end.
    let class = "Private Sub Class_Terminate()\r\n    mark = mark + 10\r\nEnd Sub\r\n";
    for module_source in [
        // Released by a statement.
        "Public mark As Long\r\nSub Main()\r\n    Dim c As Class1\r\n    Set c = New Class1\r\n    mark = 1\r\n    Set c = Nothing\r\n    mark = mark + 100\r\n    mark = mark + 1000\r\nEnd Sub\r\n",
        // Released as its procedure returns.
        "Public mark As Long\r\nSub Helper()\r\n    Dim c As Class1\r\n    Set c = New Class1\r\nEnd Sub\r\nSub Main()\r\n    mark = 1\r\n    Helper\r\n    mark = mark + 100\r\nEnd Sub\r\n",
        // Released as a function returns, inside an expression.
        "Public mark As Long\r\nFunction Helper() As Long\r\n    Dim c As Class1\r\n    Set c = New Class1\r\n    Helper = 5\r\nEnd Function\r\nSub Main()\r\n    mark = 1\r\n    mark = mark + Helper() * 100\r\n    mark = mark + 1000\r\nEnd Sub\r\n",
    ] {
        let compiled = compile(&[
            ("Mod1", ModuleKind::Procedural, module_source),
            ("Class1", ModuleKind::Class, class),
        ]);
        let services = NullHostServices::new(HostPolicy::default());
        let mut vm = Vm3::link(&[&compiled.program], &services).unwrap();
        vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
        let (front, log) = host(&compiled, vec![calcvba_vm3::debug::DebugResume::Terminate]);
        vm.set_debug_host(Some(front)).unwrap();
        assert!(vm.set_breakpoint(compiled.breakpoint("Class_Terminate", "mark = mark + 10")));
        vm.run_entry().unwrap();
        assert_eq!(log.borrow().len(), 1, "{module_source}");
        assert_eq!(
            vm.slot(0).and_then(|v| v.as_i32()),
            Some(1),
            "{module_source}"
        );
        assert!(vm.debug_take_terminated());
    }
}

#[test]
fn an_attention_request_lets_the_host_set_breakpoints_without_stopping() {
    let source = "Public mark As Long\r\nSub Main()\r\n    mark = 1\r\n    mark = 2\r\n    mark = 3\r\nEnd Sub\r\n";
    let compiled = module(source);
    let services = NullHostServices::new(HostPolicy::default());
    let mut vm = Vm3::link(&[&compiled.program], &services).unwrap();
    let attention = vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
    let (mut front, log) = host(&compiled, Vec::new());
    front.attention_breakpoint = Some(compiled.breakpoint("Main", "mark = 3"));
    vm.set_debug_host(Some(front)).unwrap();
    attention.request();
    vm.run_entry().unwrap();
    assert_eq!(*log.borrow(), ["attention", "Breakpoint mark = 3 [1]"]);
    assert_eq!(vm.slot(0).and_then(|v| v.as_i32()), Some(3));
    assert!(!vm.debug_take_terminated());
}

const DIVIDE_HANDLED: &str = "Public mark As Long\r\nFunction Divide(a As Long, b As Long) As Long\r\n    Divide = a \\ b\r\nEnd Function\r\nSub Main()\r\n    On Error GoTo Handler\r\n    mark = 1\r\n    mark = Divide(1, 0)\r\n    mark = 2\r\n    Exit Sub\r\nHandler:\r\n    mark = Err.Number\r\nEnd Sub\r\n";

const DIVIDE_UNHANDLED: &str = "Public mark As Long\r\nFunction Divide(a As Long, b As Long) As Long\r\n    Divide = a \\ b\r\nEnd Function\r\nSub Main()\r\n    mark = 1\r\n    mark = Divide(1, 0)\r\n    mark = 2\r\nEnd Sub\r\n";

/// Run `Sub Main` under an in-place host with `trapping`; the log and `mark` afterwards.
fn run_trapping(
    compiled: &Compiled,
    trapping: ErrorTrapping,
    script: Vec<DebugResume>,
) -> (Vec<String>, Option<i32>, bool) {
    let services = NullHostServices::new(HostPolicy::default());
    let mut vm = Vm3::link(&[&compiled.program], &services).unwrap();
    vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
    vm.set_error_trapping(trapping).unwrap();
    let (front, log) = host(compiled, script);
    vm.set_debug_host(Some(front)).unwrap();
    let outcome = vm.run_entry();
    let terminated = vm.debug_take_terminated();
    assert!(vm.debug_error().is_none());
    let mark = vm.slot(0).and_then(|v| v.as_i32());
    if !terminated && outcome.is_err() {
        return (log.take(), None, false);
    }
    (log.take(), mark, terminated)
}

#[test]
fn break_on_unhandled_errors_passes_a_handled_error_to_its_handler() {
    let compiled = module(DIVIDE_HANDLED);
    for trapping in [
        ErrorTrapping::Off,
        ErrorTrapping::BreakOnUnhandledErrors,
        ErrorTrapping::BreakInClassModule,
    ] {
        let (log, mark, _) = run_trapping(&compiled, trapping, Vec::new());
        assert!(log.is_empty(), "{trapping:?}: {log:?}");
        assert_eq!(mark, Some(11), "{trapping:?}");
    }
}

#[test]
fn break_on_all_errors_stops_at_a_handled_error_and_runs_its_line_again() {
    // The VBE (Q5c): F5 at the stop runs the line again, which breaks again; the handler does
    // not run.
    let compiled = module(DIVIDE_HANDLED);
    let (log, _, terminated) = run_trapping(
        &compiled,
        ErrorTrapping::BreakOnAllErrors,
        vec![
            DebugResume::Step(DebugStep::Continue),
            DebugResume::Terminate,
        ],
    );
    assert_eq!(
        log,
        [
            "Error Divide = a \\ b !11 [2]",
            "Error Divide = a \\ b !11 [2]"
        ]
    );
    assert!(terminated);
}

#[test]
fn an_unhandled_error_stops_where_it_was_raised_and_resuming_runs_that_statement_again() {
    let compiled = module(DIVIDE_UNHANDLED);
    for trapping in [
        ErrorTrapping::BreakOnUnhandledErrors,
        ErrorTrapping::BreakInClassModule,
        ErrorTrapping::BreakOnAllErrors,
    ] {
        let (log, mark, terminated) = run_trapping(
            &compiled,
            trapping,
            vec![DebugResume::Step(DebugStep::Into), DebugResume::Terminate],
        );
        assert_eq!(
            log,
            [
                "Error Divide = a \\ b !11 [2]",
                "Error Divide = a \\ b !11 [2]"
            ],
            "{trapping:?}"
        );
        assert_eq!(mark, Some(1), "{trapping:?}");
        assert!(terminated, "{trapping:?}");
    }
    // Off: the error ends the run.
    let (log, mark, terminated) = run_trapping(&compiled, ErrorTrapping::Off, Vec::new());
    assert!(log.is_empty());
    assert_eq!(mark, None);
    assert!(!terminated);
}

#[test]
fn an_unhandled_class_module_error_stops_at_the_caller_unless_breaking_in_class_modules() {
    let class = "Public Function Divide(a As Long, b As Long) As Long\r\n    Divide = a \\ b\r\nEnd Function\r\n";
    let source = "Public mark As Long\r\nSub Main()\r\n    Dim c As Class1\r\n    Set c = New Class1\r\n    mark = 1\r\n    mark = c.Divide(1, 0)\r\n    mark = 2\r\nEnd Sub\r\n";
    let compiled = compile(&[
        ("Mod1", ModuleKind::Procedural, source),
        ("Class1", ModuleKind::Class, class),
    ]);
    let (log, mark, _) = run_trapping(
        &compiled,
        ErrorTrapping::BreakOnUnhandledErrors,
        vec![DebugResume::Terminate],
    );
    assert_eq!(log, ["Error mark = c.Divide(1, 0) !11 [1]"]);
    assert_eq!(mark, Some(1));
    for trapping in [
        ErrorTrapping::BreakInClassModule,
        ErrorTrapping::BreakOnAllErrors,
    ] {
        let (log, mark, _) = run_trapping(&compiled, trapping, vec![DebugResume::Terminate]);
        assert_eq!(log, ["Error Divide = a \\ b !11 [2]"], "{trapping:?}");
        assert_eq!(mark, Some(1));
    }
}

#[test]
fn a_debug_call_parks_at_an_unhandled_error_and_resumes_by_running_the_statement_again() {
    let compiled = module(DIVIDE_UNHANDLED);
    let services = NullHostServices::new(HostPolicy::default());
    let mut vm = Vm3::link(&[&compiled.program], &services).unwrap();
    vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
    vm.set_error_trapping(ErrorTrapping::BreakOnUnhandledErrors)
        .unwrap();
    let main = compiled.func("Main");
    let stop = stopped(
        vm.debug_call(0, main, Vec::new(), DebugStep::Continue)
            .unwrap(),
    );
    assert_eq!(stop.reason, StopReason::Error);
    assert_eq!(compiled.text(stop.at), "Divide = a \\ b");
    assert_eq!(vm.debug_error().map(|fault| fault.code), Some(11));
    assert_eq!(vm.debug_frames().len(), 2);
    let again = stopped(vm.debug_resume(DebugStep::Over).unwrap());
    assert_eq!(again.reason, StopReason::Error);
    assert_eq!(again.at, stop.at);
    assert_ne!(again.pause, stop.pause);
    vm.debug_abandon();
    assert!(vm.debug_stopped().is_none());
    assert!(vm.debug_error().is_none());
    // The next invocation starts clean.
    vm.set_error_trapping(ErrorTrapping::Off).unwrap();
    let error = vm
        .debug_call(0, main, Vec::new(), DebugStep::Continue)
        .unwrap_err();
    assert!(matches!(error, calcvba_vm3::Vm3Error::Fault(ref fault) if fault.code == 11));
}

#[test]
fn an_object_view_lists_a_class_instance_fields_without_running_its_code() {
    let class = "Public n As Long\r\nPrivate s As String\r\nPublic child As Class1\r\nPublic Property Get Twice() As Long\r\n    Twice = n * 2\r\nEnd Property\r\n";
    let source = "Sub Main()\r\n    Dim c As Class1\r\n    Set c = New Class1\r\n    c.n = 21\r\n    Set c.child = New Class1\r\n    Set c = c\r\nEnd Sub\r\n";
    let compiled = compile(&[
        ("Mod1", ModuleKind::Procedural, source),
        ("Class1", ModuleKind::Class, class),
    ]);
    let services = NullHostServices::new(HostPolicy::default());
    let mut vm = Vm3::link(&[&compiled.program], &services).unwrap();
    vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
    assert!(vm.set_breakpoint(compiled.breakpoint("Main", "Set c = c")));
    let main = compiled.func("Main");
    let stop = stopped(
        vm.debug_call(0, main, Vec::new(), DebugStep::Continue)
            .unwrap(),
    );
    assert_eq!(stop.reason, StopReason::Breakpoint);
    let frame = vm.debug_frames()[0];
    let c = read(&vm, &compiled, &frame, "c").expect("c");
    let view = calcvba_vm3::debug::object_fields(&c).expect("a project instance");
    assert_eq!(view.type_name, "Class1");
    let names: Vec<&str> = view.fields.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, ["n", "s", "child"]);
    assert_eq!(view.fields[0].1.as_i32(), Some(21));
    let child = calcvba_vm3::debug::object_fields(&view.fields[2].1).expect("the child");
    assert_eq!(child.fields[0].1.as_i32(), Some(0), "{child:?}");
    assert_eq!(
        child.fields[1].1.vtype(),
        calcvba_runtime::variant::VarType::String
    );
    assert!(
        calcvba_vm3::debug::object_fields(&child.fields[2].1).is_none(),
        "Nothing has no fields"
    );
    assert!(calcvba_vm3::debug::object_fields(&Variant::from_i32(1)).is_none());
    vm.debug_abandon();
}

#[derive(Default)]
pub(super) struct Printed(std::sync::Mutex<Vec<String>>);

impl calcvba_hal::callbacks::HostCallbacks for Printed {
    fn on_msg_box(&self, _prompt: &str, style: i32) -> i32 {
        style.max(1)
    }
    fn on_input_box(&self, _prompt: &str, default: &str) -> String {
        default.to_string()
    }
    fn on_status_bar(&self, _text: &str) {}
    fn on_debug_print(&self, text: &str) {
        self.0.lock().unwrap().push(text.to_string());
    }
}

impl Printed {
    pub(super) fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
}

pub(super) fn printing_host() -> (
    std::sync::Arc<dyn calcvba_hal::HostServices>,
    std::sync::Arc<Printed>,
) {
    let printed = std::sync::Arc::new(Printed::default());
    let services = calcvba_hal::adapters::builder::HostBuilder::new()
        .profile(calcvba_hal::model::HalProfileId::Linux)
        .callbacks(printed.clone())
        .build();
    (services, printed)
}

impl Compiled {
    pub(super) fn in_frame(
        &self,
        frame: &DebugFrame,
        input: calcvba_bind::frame_code::FrameInput<'_>,
    ) -> Result<calcvba_ir::source_map::FrameCode, calcvba_bind::frame_code::FrameCompileError>
    {
        calcvba_bind::frame_code::compile_in_frame(
            &self.manifest,
            &NullTypeLibs,
            &self.program,
            &self.map,
            frame.at.func,
            input,
            &ElaborateOptions::default(),
        )
    }

    /// Compile debugger input for no procedure (design mode).
    pub(super) fn in_project(
        &self,
        input: calcvba_bind::frame_code::FrameInput<'_>,
    ) -> Result<calcvba_ir::source_map::FrameCode, calcvba_bind::frame_code::FrameCompileError>
    {
        calcvba_bind::frame_code::compile_in_project(
            &self.manifest,
            &NullTypeLibs,
            &self.program,
            input,
            &ElaborateOptions::default(),
        )
    }

    /// Run Immediate-window `line` in `frame`.
    pub(super) fn immediate(
        &self,
        vm: &mut Vm3<'_>,
        frame: &DebugFrame,
        line: &str,
    ) -> Result<(), calcvba_vm3::Vm3Error> {
        let code = self
            .in_frame(frame, calcvba_bind::frame_code::FrameInput::Immediate(line))
            .unwrap_or_else(|error| panic!("{line}: {error:?}"));
        vm.debug_execute(frame, code)
            .map(|value| assert!(value.is_none()))
    }

    /// Evaluate watch `expression` in `frame`.
    pub(super) fn watch(&self, vm: &mut Vm3<'_>, frame: &DebugFrame, expression: &str) -> Variant {
        let code = self
            .in_frame(
                frame,
                calcvba_bind::frame_code::FrameInput::Watch(expression),
            )
            .unwrap_or_else(|error| panic!("{expression}: {error:?}"));
        vm.debug_execute(frame, code)
            .unwrap_or_else(|error| panic!("{expression}: {error}"))
            .expect("a watch value")
    }
}

const FRAME_PROGRAM: &str = "Public total As Long\r\nSub Main()\r\n    Dim r As Long\r\n    Dim a(1 To 3) As Long\r\n    r = 3\r\n    a(2) = 7\r\n    Bump r\r\n    total = r + a(2)\r\nEnd Sub\r\nSub Bump(n As Long)\r\n    n = n + 1\r\nEnd Sub\r\nFunction Twice(ByVal v As Long) As Long\r\n    Twice = v * 2\r\n    Twice = Twice + 0\r\nEnd Function\r\n";

#[test]
fn the_immediate_window_prints_assigns_and_calls_in_the_paused_frame() {
    let compiled = module(FRAME_PROGRAM);
    let (services, printed) = printing_host();
    let mut vm = Vm3::link(&[&compiled.program], &*services).unwrap();
    vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
    assert!(vm.set_breakpoint(compiled.breakpoint("Main", "Bump r")));
    let main = compiled.func("Main");
    stopped(
        vm.debug_call(0, main, Vec::new(), DebugStep::Continue)
            .unwrap(),
    );
    let frame = vm.debug_frames()[0];
    compiled
        .immediate(&mut vm, &frame, "? \"r=\" & r & \" a2=\" & a(2)")
        .unwrap();
    assert_eq!(printed.take(), ["r=3 a2=7"]);
    compiled
        .immediate(&mut vm, &frame, "Print \"twice \" & Twice(r)")
        .unwrap();
    assert_eq!(printed.take(), ["twice 6"]);
    compiled.immediate(&mut vm, &frame, "r = r * 10").unwrap();
    assert!(printed.take().is_empty());
    assert_eq!(long(read(&vm, &compiled, &frame, "r")), 30);
    // `?` takes Debug.Print's output list: numbers keep their sign space and trailing
    // space, `,` moves to the next 14-column zone, and a trailing `;` keeps the line open.
    compiled
        .immediate(&mut vm, &frame, "? r; -r, a(2);")
        .unwrap();
    assert!(printed.take().is_empty());
    compiled.immediate(&mut vm, &frame, "? \"|\"").unwrap();
    assert_eq!(printed.take(), [" 30 -30        7 |"]);
    assert_eq!(
        compiled.watch(&mut vm, &frame, "a(2) + r").as_i32(),
        Some(37)
    );
    let a = compiled.watch(&mut vm, &frame, "a");
    assert!(a.as_safearray().is_some(), "{a:?}");
    // The run goes on with what the Immediate window changed, and the fixed-size array is
    // the paused frame's own.
    assert!(
        finished(vm.debug_resume(DebugStep::Continue).unwrap()).vtype()
            == calcvba_runtime::variant::VarType::Empty
    );
    assert_eq!(vm.slot(0).and_then(|v| v.as_i32()), Some(38));
}

#[test]
fn immediate_input_writes_through_a_byref_parameter_and_the_function_result() {
    let compiled = module(FRAME_PROGRAM);
    let (services, _printed) = printing_host();
    let mut vm = Vm3::link(&[&compiled.program], &*services).unwrap();
    vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
    assert!(vm.set_breakpoint(compiled.breakpoint("Bump", "n = n + 1")));
    stopped(
        vm.debug_call(0, compiled.func("Main"), Vec::new(), DebugStep::Continue)
            .unwrap(),
    );
    let frame = vm.debug_frames()[0];
    compiled.immediate(&mut vm, &frame, "n = 100").unwrap();
    finished(vm.debug_resume(DebugStep::Continue).unwrap());
    assert_eq!(vm.slot(0).and_then(|v| v.as_i32()), Some(108));

    assert!(vm.set_breakpoint(compiled.breakpoint("Twice", "Twice = Twice + 0")));
    let twice = compiled.func("Twice");
    stopped(
        vm.debug_call(0, twice, vec![Variant::from_i32(5)], DebugStep::Continue)
            .unwrap(),
    );
    let frame = vm.debug_frames()[0];
    assert_eq!(compiled.watch(&mut vm, &frame, "Twice").as_i32(), Some(10));
    compiled.immediate(&mut vm, &frame, "Twice = 1").unwrap();
    let value = finished(vm.debug_resume(DebugStep::Continue).unwrap());
    assert_eq!(value.as_i32(), Some(1));
}

#[test]
fn immediate_input_in_a_class_method_sees_the_instance() {
    let class = "Public n As Long\r\nPublic Sub Add(k As Long)\r\n    n = n + k\r\nEnd Sub\r\n";
    let source = "Public total As Long\r\nSub Main()\r\n    Dim c As Class1\r\n    Set c = New Class1\r\n    c.n = 40\r\n    c.Add 2\r\n    total = c.n\r\nEnd Sub\r\n";
    let compiled = compile(&[
        ("Mod1", ModuleKind::Procedural, source),
        ("Class1", ModuleKind::Class, class),
    ]);
    let (services, printed) = printing_host();
    let mut vm = Vm3::link(&[&compiled.program], &*services).unwrap();
    vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
    assert!(vm.set_breakpoint(compiled.breakpoint("Add", "n = n + k")));
    stopped(
        vm.debug_call(0, compiled.func("Main"), Vec::new(), DebugStep::Continue)
            .unwrap(),
    );
    let frame = vm.debug_frames()[0];
    compiled
        .immediate(&mut vm, &frame, "? n + k & \" \" & Me.n")
        .unwrap();
    assert_eq!(printed.take(), ["42 40"]);
    compiled.immediate(&mut vm, &frame, "Me.n = 100").unwrap();
    let me = compiled.watch(&mut vm, &frame, "Me");
    assert_eq!(
        calcvba_vm3::debug::object_fields(&me).unwrap().fields[0]
            .1
            .as_i32(),
        Some(100)
    );
    finished(vm.debug_resume(DebugStep::Continue).unwrap());
    assert_eq!(vm.slot(0).and_then(|v| v.as_i32()), Some(102));
}

#[test]
fn immediate_errors_leave_the_paused_invocation_as_it_was() {
    let compiled = module(FRAME_PROGRAM);
    let (services, printed) = printing_host();
    let mut vm = Vm3::link(&[&compiled.program], &*services).unwrap();
    vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
    assert!(vm.set_breakpoint(compiled.breakpoint("Main", "Bump r")));
    stopped(
        vm.debug_call(0, compiled.func("Main"), Vec::new(), DebugStep::Continue)
            .unwrap(),
    );
    let frame = vm.debug_frames()[0];
    let error = compiled.immediate(&mut vm, &frame, "? r / 0").unwrap_err();
    assert!(matches!(error, calcvba_vm3::Vm3Error::Fault(ref fault) if fault.code == 11));
    assert!(matches!(
        compiled.in_frame(
            &frame,
            calcvba_bind::frame_code::FrameInput::Immediate("? (")
        ),
        Err(calcvba_bind::frame_code::FrameCompileError::Compile(_))
    ));
    assert!(matches!(
        compiled.in_frame(
            &frame,
            calcvba_bind::frame_code::FrameInput::Immediate("r = 1\r\nr = 2")
        ),
        Err(calcvba_bind::frame_code::FrameCompileError::Unsupported(_))
    ));
    assert_eq!(vm.debug_frames(), [frame]);
    compiled.immediate(&mut vm, &frame, "? r").unwrap();
    assert_eq!(printed.take().len(), 1);
    finished(vm.debug_resume(DebugStep::Continue).unwrap());
    assert_eq!(vm.slot(0).and_then(|v| v.as_i32()), Some(11));
}

/// Runs one Immediate line at its first stop, then continues.
struct ImmediateHost<'c> {
    compiled: &'c Compiled,
    line: Option<&'static str>,
}

impl<'c> calcvba_vm3::debug::DebugHost<'c> for ImmediateHost<'c> {
    fn stopped(&mut self, vm: &mut Vm3<'c>, _stop: DebugStop) -> DebugResume {
        if let Some(line) = self.line.take() {
            let frame = vm.debug_frames()[0];
            self.compiled.immediate(vm, &frame, line).unwrap();
        }
        DebugResume::Step(DebugStep::Continue)
    }
}

#[test]
fn an_in_place_host_runs_immediate_input_at_its_stop() {
    let compiled = module(FRAME_PROGRAM);
    let (services, _printed) = printing_host();
    let mut vm = Vm3::link(&[&compiled.program], &*services).unwrap();
    vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
    vm.set_debug_host(Some(Box::new(ImmediateHost {
        compiled: &compiled,
        line: Some("r = 50"),
    })))
    .unwrap();
    assert!(vm.set_breakpoint(compiled.breakpoint("Main", "Bump r")));
    vm.run_entry().unwrap();
    assert_eq!(vm.slot(0).and_then(|v| v.as_i32()), Some(58));
}

#[test]
fn a_record_view_lists_a_udt_values_fields() {
    let source = "Type Point\r\n    X As Long\r\n    Name As String\r\nEnd Type\r\nSub Main()\r\n    Dim p As Point\r\n    p.X = 5\r\n    p.Name = \"a\"\r\n    p.X = 6\r\nEnd Sub\r\n";
    let compiled = module(source);
    let services = NullHostServices::new(HostPolicy::default());
    let mut vm = Vm3::link(&[&compiled.program], &services).unwrap();
    vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
    assert!(vm.set_breakpoint(compiled.breakpoint("Main", "p.X = 6")));
    stopped(
        vm.debug_call(0, compiled.func("Main"), Vec::new(), DebugStep::Continue)
            .unwrap(),
    );
    let frame = vm.debug_frames()[0];
    let p = read(&vm, &compiled, &frame, "p").expect("p");
    let view = calcvba_vm3::debug::record_fields(&p, &compiled.map).expect("a UDT value");
    assert_eq!(view.type_name, "Point");
    let names: Vec<&str> = view.fields.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, ["X", "Name"]);
    assert_eq!(view.fields[0].1.as_i32(), Some(5));
    assert_eq!(
        view.fields[1]
            .1
            .as_bstr()
            .map(|text| text.to_string())
            .as_deref(),
        Some("a")
    );
    assert!(calcvba_vm3::debug::record_fields(&Variant::from_i32(1), &compiled.map).is_none());
    vm.debug_abandon();
}

const EDIT_PROGRAM: &str = "Public total As Long\r\nSub Main()\r\n    total = Twice(1)\r\n    total = total + Twice(10)\r\nEnd Sub\r\nFunction Twice(ByVal v As Long) As Long\r\n    Twice = v * 2\r\nEnd Function\r\n";

#[test]
fn an_edit_to_a_procedure_off_the_stack_takes_effect_at_its_next_call() {
    let compiled = module(EDIT_PROGRAM);
    let services = NullHostServices::new(HostPolicy::default());
    let mut vm = Vm3::link(&[&compiled.program], &services).unwrap();
    vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
    let at = compiled.breakpoint("Main", "total = total + Twice(10)");
    assert!(vm.set_breakpoint(at));
    let twice_line = compiled.breakpoint("Twice", "Twice = v * 2");
    stopped(
        vm.debug_call(0, compiled.func("Main"), Vec::new(), DebugStep::Continue)
            .unwrap(),
    );
    let edited = module(&EDIT_PROGRAM.replace("v * 2", "v * 3"));
    let changed = vm
        .debug_replace_program(0, edited.program.clone(), &edited.map)
        .unwrap();
    assert_eq!(changed, [compiled.func("Twice")]);
    // The stop stays where it was and the breakpoint in the unchanged Main survives.
    assert_eq!(vm.debug_frames()[0].at, at);
    assert!(vm.clear_breakpoint(at));
    assert!(
        !vm.clear_breakpoint(twice_line),
        "a breakpoint in Twice's old code is gone"
    );
    finished(vm.debug_resume(DebugStep::Continue).unwrap());
    assert_eq!(vm.slot(0).and_then(|v| v.as_i32()), Some(2 + 30));
}

#[test]
fn an_edit_the_runtime_cannot_continue_with_leaves_the_run_unchanged() {
    let compiled = module(EDIT_PROGRAM);
    let services = NullHostServices::new(HostPolicy::default());
    let mut vm = Vm3::link(&[&compiled.program], &services).unwrap();
    vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
    assert!(vm.set_breakpoint(compiled.breakpoint("Twice", "Twice = v * 2")));
    stopped(
        vm.debug_call(0, compiled.func("Main"), Vec::new(), DebugStep::Continue)
            .unwrap(),
    );
    for edit in [
        // Twice has a frame on the stack.
        EDIT_PROGRAM.replace("v * 2", "v * 3"),
        // So has Main.
        EDIT_PROGRAM.replace("total = Twice(1)", "total = Twice(2)"),
        // A new module variable.
        EDIT_PROGRAM.replace(
            "Public total As Long",
            "Public total As Long\r\nPublic extra As Long",
        ),
        // A new procedure.
        format!("{EDIT_PROGRAM}Sub Extra()\r\nEnd Sub\r\n"),
    ] {
        let edited = module(&edit);
        let error = vm
            .debug_replace_program(0, edited.program.clone(), &edited.map)
            .unwrap_err();
        assert!(
            matches!(error, calcvba_vm3::debug::EditError::NeedsReset(_)),
            "{edit}: {error:?}"
        );
    }
    vm.clear_breakpoints();
    finished(vm.debug_resume(DebugStep::Continue).unwrap());
    assert_eq!(vm.slot(0).and_then(|v| v.as_i32()), Some(2 + 20));
}

/// RUN-ON-WINDOWS Q8e: a `Dim` added to a procedure paused in a call goes on without a reset.
/// The caller keeps its place in the statement, the value the statement already computed and
/// its `For` loop.
#[test]
fn a_variable_added_to_a_paused_caller_keeps_its_statement_and_loop() {
    let source = "Public total As Long\r\nSub Main()\r\n    Dim i As Long, s As String\r\n    For i = 1 To 3\r\n        total = total + Twice(i) * 10 + Twice(i + 1)\r\n        s = s & i\r\n    Next i\r\n    total = total + Len(s)\r\nEnd Sub\r\nFunction Twice(ByVal v As Long) As Long\r\n    Twice = v * 2\r\nEnd Function\r\n";
    let compiled = module(source);
    let services = NullHostServices::new(HostPolicy::default());
    let mut vm = Vm3::link(&[&compiled.program], &services).unwrap();
    vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
    assert!(vm.set_breakpoint(compiled.breakpoint("Twice", "Twice = v * 2")));
    stopped(
        vm.debug_call(0, compiled.func("Main"), Vec::new(), DebugStep::Continue)
            .unwrap(),
    );
    // In Twice(i + 1), with Twice(i) * 10 computed.
    stopped(vm.debug_resume(DebugStep::Continue).unwrap());
    let edited =
        module(&source.replace("Sub Main()\r\n", "Sub Main()\r\n    Dim extra As Long\r\n"));
    let changed = vm
        .debug_replace_program(0, edited.program.clone(), &edited.map)
        .unwrap();
    assert_eq!(changed, [compiled.func("Main")]);
    assert_eq!(
        edited.text(vm.debug_frames()[1].at),
        "total = total + Twice(i) * 10 + Twice(i + 1)"
    );
    vm.clear_breakpoints();
    finished(vm.debug_resume(DebugStep::Continue).unwrap());
    // (20 + 4) + (40 + 6) + (60 + 8), and "123".
    assert_eq!(vm.slot(0).and_then(|v| v.as_i32()), Some(138 + 3));
}

#[test]
fn an_edit_can_call_a_library_function_the_program_did_not_use() {
    let source = "Public total As Long\r\nSub Main()\r\n    total = Len(Mid(\"xyz\", 2))\r\n    total = total + Twice(10)\r\nEnd Sub\r\nFunction Twice(ByVal v As Long) As Long\r\n    Twice = v * 2\r\nEnd Function\r\n";
    let compiled = module(source);
    let services = NullHostServices::new(HostPolicy::default());
    let mut vm = Vm3::link(&[&compiled.program], &services).unwrap();
    vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
    assert!(vm.set_breakpoint(compiled.breakpoint("Main", "total = total + Twice(10)")));
    stopped(
        vm.debug_call(0, compiled.func("Main"), Vec::new(), DebugStep::Continue)
            .unwrap(),
    );
    // The host compiles the edit keeping the running program's imports, so the new library
    // call appends one.
    let edited = manifest(&[(
        "Mod1",
        ModuleKind::Procedural,
        &source.replace("v * 2", "v * 2 + Len(UCase(\"abc\"))"),
    )]);
    let core = calcvba_bind::bind_program_with_source_map_keeping_imports(
        &edited,
        &NullTypeLibs,
        &compiled.program.imports,
    )
    .unwrap();
    let (program, map) =
        elaborate_with_source_map(&core, &ElaborateOptions::default()).expect("elaborate");
    assert!(program.imports.len() > compiled.program.imports.len());
    let changed = vm.debug_replace_program(0, program, &map.unwrap()).unwrap();
    assert_eq!(changed, [compiled.func("Twice")]);
    vm.clear_breakpoints();
    finished(vm.debug_resume(DebugStep::Continue).unwrap());
    assert_eq!(vm.slot(0).and_then(|v| v.as_i32()), Some(2 + 23));
}

const RESET_PROGRAM: &str = "Public calls As Long\r\nFunction Count() As Long\r\n    calls = calls + 1\r\n    Count = calls\r\nEnd Function\r\nFunction Handled() As Long\r\n    On Error Resume Next\r\n    Handled = 1 / 0\r\n    Handled = 7\r\nEnd Function\r\n";

/// A host that resets the way the VBE's Reset does (module-level and Static state cleared) by
/// linking a fresh VM hands its debugger over: the attached IDE keeps its breakpoints, watches,
/// Error Trapping option and pause handle, and the fresh VM starts from clean module state.
#[test]
fn a_reset_by_linking_a_fresh_vm_keeps_the_debugger() {
    use calcvba_vm3::debug::WatchBreak;
    let compiled = module(RESET_PROGRAM);
    let services = NullHostServices::new(HostPolicy::default());
    let mut vm = Vm3::link(&[&compiled.program], &services).unwrap();
    let pause = vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
    let count = compiled.func("Count");
    let handled = compiled.func("Handled");
    let at = compiled.breakpoint("Count", "calls = calls + 1");
    assert!(vm.set_breakpoint(at));
    vm.set_error_trapping(ErrorTrapping::BreakOnAllErrors)
        .unwrap();
    let code = calcvba_bind::frame_code::compile_in_frame(
        &compiled.manifest,
        &NullTypeLibs,
        &compiled.program,
        &compiled.map,
        count,
        calcvba_bind::frame_code::FrameInput::Watch("calls > 100"),
        &ElaborateOptions::default(),
    )
    .unwrap();
    let watch = vm
        .add_break_watch(0, count, code, WatchBreak::WhenTrue)
        .unwrap();
    for expected in [1, 2] {
        let stop = stopped(
            vm.debug_call(0, count, Vec::new(), DebugStep::Continue)
                .unwrap(),
        );
        assert_eq!(stop.at, at);
        let value = finished(vm.debug_resume(DebugStep::Continue).unwrap());
        assert_eq!(value.as_i32(), Some(expected));
    }

    let mut next = Vm3::link(&[&compiled.program], &services).unwrap();
    vm.debug_hand_over(&mut next).unwrap();
    // The old VM has no debugger left.
    assert!(!vm.set_breakpoint(at));
    assert!(
        vm.debug_call(0, count, Vec::new(), DebugStep::Continue)
            .is_err()
    );
    drop(vm);

    // The breakpoint stops in the fresh VM, whose module variable starts again.
    let stop = stopped(
        next.debug_call(0, count, Vec::new(), DebugStep::Continue)
            .unwrap(),
    );
    assert_eq!(stop.at, at);
    let value = finished(next.debug_resume(DebugStep::Continue).unwrap());
    assert_eq!(value.as_i32(), Some(1));
    // The same pause handle stops the fresh VM; Break on All Errors stops at the handled error.
    pause.request();
    let stop = stopped(
        next.debug_call(0, handled, Vec::new(), DebugStep::Continue)
            .unwrap(),
    );
    assert_eq!(stop.reason, StopReason::Pause);
    let stop = stopped(next.debug_resume(DebugStep::Continue).unwrap());
    assert_eq!(stop.reason, StopReason::Error);
    // F5 runs the line again and it breaks again (Q5c); with the option changed meanwhile the
    // handler gets the error.
    let again = stopped(next.debug_resume(DebugStep::Continue).unwrap());
    assert_eq!((again.reason, again.at), (StopReason::Error, stop.at));
    next.set_error_trapping(ErrorTrapping::BreakOnUnhandledErrors)
        .unwrap();
    let value = finished(next.debug_resume(DebugStep::Continue).unwrap());
    assert_eq!(value.as_i32(), Some(7));
    assert!(next.remove_break_watch(watch));
}

/// A hand-over waits until no run is stopped, takes an edit the run continued with along (the
/// code stays edited after a reset), and refuses a VM linked from another compilation.
#[test]
fn a_debugger_hand_over_keeps_edits_and_waits_for_the_run_to_end() {
    let compiled = module(EDIT_PROGRAM);
    let other = module(&EDIT_PROGRAM.replace("Public total As Long", "Public total As Double"));
    let services = NullHostServices::new(HostPolicy::default());
    let mut vm = Vm3::link(&[&compiled.program], &services).unwrap();
    vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
    let main = compiled.func("Main");
    let at = compiled.breakpoint("Main", "total = total + Twice(10)");
    assert!(vm.set_breakpoint(at));
    stopped(
        vm.debug_call(0, main, Vec::new(), DebugStep::Continue)
            .unwrap(),
    );

    let mut next = Vm3::link(&[&compiled.program], &services).unwrap();
    assert!(vm.debug_hand_over(&mut next).is_err(), "a run is stopped");
    let edited = module(&EDIT_PROGRAM.replace("v * 2", "v * 3"));
    vm.debug_replace_program(0, edited.program.clone(), &edited.map)
        .unwrap();
    finished(vm.debug_resume(DebugStep::Continue).unwrap());
    assert_eq!(vm.slot(0).and_then(|v| v.as_i32()), Some(2 + 30));

    let mut elsewhere = Vm3::link(&[&other.program], &services).unwrap();
    assert!(
        vm.debug_hand_over(&mut elsewhere).is_err(),
        "another compilation"
    );

    vm.debug_hand_over(&mut next).unwrap();
    drop(vm);
    let stop = stopped(
        next.debug_call(0, main, Vec::new(), DebugStep::Continue)
            .unwrap(),
    );
    assert_eq!(stop.at, at);
    finished(next.debug_resume(DebugStep::Continue).unwrap());
    assert_eq!(next.slot(0).and_then(|v| v.as_i32()), Some(3 + 30));
}

const WATCH_PROGRAM: &str = "Public total As Long\r\nSub Main()\r\n    Dim i As Long\r\n    For i = 1 To 5\r\n        total = total + i\r\n    Next i\r\n    total = total * 2\r\nEnd Sub\r\nSub Main2()\r\n    total = 0\r\n    Bump\r\n    total = total + 1\r\nEnd Sub\r\nSub Bump()\r\n    total = total + 100\r\n    total = total + 100\r\nEnd Sub\r\n";

/// Run `func` with break watch `expression` (in `func`'s context) until it finishes; each
/// stop's statement, `total` and frame count.
fn watch_stops(
    func: &str,
    expression: &str,
    kind: calcvba_vm3::debug::WatchBreak,
) -> Vec<(String, i32, usize)> {
    watch_stops_in(func, func, false, expression, kind)
}

/// [`watch_stops`] running `run`, the watch compiled in `context`, or in `context`'s module
/// (the Watch dialog's Module context) when `module`.
fn watch_stops_in(
    run: &str,
    context: &str,
    module_context: bool,
    expression: &str,
    kind: calcvba_vm3::debug::WatchBreak,
) -> Vec<(String, i32, usize)> {
    let compiled = module(WATCH_PROGRAM);
    let services = NullHostServices::new(HostPolicy::default());
    let mut vm = Vm3::link(&[&compiled.program], &services).unwrap();
    vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
    let context = compiled.func(context);
    let func = compiled.func(run);
    let code = calcvba_bind::frame_code::compile_in_frame(
        &compiled.manifest,
        &NullTypeLibs,
        &compiled.program,
        &compiled.map,
        context,
        calcvba_bind::frame_code::FrameInput::Watch(expression),
        &ElaborateOptions::default(),
    )
    .unwrap();
    let id = if module_context {
        vm.add_module_break_watch(0, context, code, kind).unwrap()
    } else {
        vm.add_break_watch(0, context, code, kind).unwrap()
    };
    let mut outcome = vm
        .debug_call(0, func, Vec::new(), DebugStep::Continue)
        .unwrap();
    let mut stops = Vec::new();
    while let DebugOutcome::Stopped(stop) = outcome {
        assert_eq!(stop.reason, StopReason::Watch);
        assert_eq!(vm.debug_triggered_watch(), Some(id));
        stops.push((
            compiled.stop_text(&stop),
            long(vm.debug_global(0, 0).cloned()),
            vm.debug_frames().len(),
        ));
        outcome = vm.debug_resume(DebugStep::Continue).unwrap();
    }
    assert!(vm.debug_triggered_watch().is_none());
    assert!(vm.remove_break_watch(id));
    assert!(!vm.remove_break_watch(id));
    stops
}

fn stops(list: &[(&str, i32, usize)]) -> Vec<(String, i32, usize)> {
    list.iter()
        .map(|(text, total, frames)| (text.to_string(), *total, *frames))
        .collect()
}

#[test]
fn a_watch_breaks_after_each_statement_its_value_is_true_after() {
    use calcvba_vm3::debug::WatchBreak;
    assert_eq!(
        // The VBE (Q7e) breaks once, on the line after the change, and runs on to the end
        // while the value stays true.
        watch_stops("Main", "total > 6", WatchBreak::WhenTrue),
        stops(&[("Next i", 10, 1)])
    );
    // Not valid for a string: a string never breaks.
    assert!(watch_stops("Main", "\"1\"", WatchBreak::WhenTrue).is_empty());
}

#[test]
fn a_watch_breaks_after_each_statement_that_changes_its_value() {
    use calcvba_vm3::debug::WatchBreak;
    assert_eq!(
        watch_stops("Main", "total", WatchBreak::WhenChanged),
        // The VBE (Q7e): at `Next i` after each change, and at `End Sub` after the last.
        stops(&[
            ("Next i", 1, 1),
            ("Next i", 3, 1),
            ("Next i", 6, 1),
            ("Next i", 10, 1),
            ("Next i", 15, 1),
            ("End Sub", 30, 1),
        ])
    );
}

#[test]
fn a_procedure_watch_is_evaluated_while_its_procedure_is_on_the_stack() {
    use calcvba_vm3::debug::WatchBreak;
    assert_eq!(
        watch_stops("Main2", "total", WatchBreak::WhenChanged),
        stops(&[
            ("total = total + 100", 100, 2),
            ("End Sub", 200, 2),
            ("End Sub", 201, 1)
        ])
    );
}

/// A watch that comes into its context has not changed (the VBE, Q7e: `total` goes from
/// `<Out of context>` to a value on entry, with no break), so one on a local does not break on
/// the procedure's first line.
#[test]
fn a_watch_on_a_local_does_not_break_where_its_procedure_starts() {
    use calcvba_vm3::debug::WatchBreak;
    assert_eq!(
        watch_stops("Main", "i", WatchBreak::WhenChanged),
        stops(&[
            ("total = total + i", 0, 1),
            ("total = total + i", 1, 1),
            ("total = total + i", 3, 1),
            ("total = total + i", 6, 1),
            ("total = total + i", 10, 1),
            ("total = total * 2", 15, 1),
        ])
    );
}

/// The VBE (Q7f): a watch with a Module context is evaluated whatever procedure runs.
#[test]
fn a_module_watch_is_evaluated_in_every_procedure() {
    use calcvba_vm3::debug::WatchBreak;
    // Main2 is not on the stack: its watch has no context while Bump runs.
    assert!(watch_stops_in("Bump", "Main2", false, "total", WatchBreak::WhenChanged).is_empty());
    assert_eq!(
        watch_stops_in("Bump", "Main2", true, "total", WatchBreak::WhenChanged),
        stops(&[("total = total + 100", 100, 1), ("End Sub", 200, 1)])
    );
}

#[test]
fn a_watch_can_call_a_library_function_the_program_does_not_use() {
    let source = "Sub Main()\r\n    Dim s As String\r\n    s = \"ab\"\r\n    s = s & \"c\"\r\nEnd Sub\r\nSub Other()\r\n    Debug.Print Mid(\"xyz\", 2)\r\nEnd Sub\r\n";
    let compiled = module(source);
    let (services, printed) = printing_host();
    let mut vm = Vm3::link(&[&compiled.program], &*services).unwrap();
    vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
    assert!(vm.set_breakpoint(compiled.breakpoint("Main", "s = s & \"c\"")));
    stopped(
        vm.debug_call(0, compiled.func("Main"), Vec::new(), DebugStep::Continue)
            .unwrap(),
    );
    let frame = vm.debug_frames()[0];
    assert_eq!(compiled.watch(&mut vm, &frame, "Len(s)").as_i32(), Some(2));
    let upper = compiled.watch(&mut vm, &frame, "UCase(s)");
    assert_eq!(
        upper.as_bstr().map(|text| text.to_string()).as_deref(),
        Some("AB")
    );
    compiled
        .immediate(&mut vm, &frame, "? Left(s, 1) & Mid(s, 2)")
        .unwrap();
    assert_eq!(printed.take(), ["ab"]);
    finished(vm.debug_resume(DebugStep::Continue).unwrap());
}

#[test]
fn a_compile_error_in_debugger_input_points_into_the_input() {
    use calcvba_bind::frame_code::{FrameCompileError, FrameInput};
    let compiled = module(FRAME_PROGRAM);
    let services = NullHostServices::new(HostPolicy::default());
    let mut vm = Vm3::link(&[&compiled.program], &services).unwrap();
    vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
    assert!(vm.set_breakpoint(compiled.breakpoint("Main", "Bump r")));
    stopped(
        vm.debug_call(0, compiled.func("Main"), Vec::new(), DebugStep::Continue)
            .unwrap(),
    );
    let frame = vm.debug_frames()[0];
    for (input, offset) in [
        (FrameInput::Watch("r +"), 3),
        (FrameInput::Immediate("  ? r *"), 7),
        (FrameInput::Immediate("Print ("), 7),
        (FrameInput::Immediate("r = = 2"), 4),
        (FrameInput::Immediate("If r > 1 Then"), 13),
        (FrameInput::Immediate(" Bump 1, 2"), 1),
        (FrameInput::Watch("Twice(r, r)"), 0),
        (FrameInput::Immediate("r = 1: Nope 1"), 7),
    ] {
        let Err(FrameCompileError::Compile(error)) = compiled.in_frame(&frame, input) else {
            panic!("{input:?} compiled");
        };
        assert_eq!(error.offset, Some(offset), "{input:?}: {error:?}");
        let message = error.to_string();
        assert!(
            !message.contains("offset") && !message.contains("Mod1"),
            "{message}"
        );
        assert!(!message.is_empty());
    }
    vm.debug_abandon();
}

#[test]
fn debugger_input_reaches_a_referenced_project() {
    use calcvba_symbol::manifest::{ProjectReference, ReferencedProjectManifest};
    let lib_source = "Public libCount As Long\r\nPublic Function Triple(ByVal x As Long) As Long\r\n    libCount = libCount + 1\r\n    Triple = x * 3\r\nEnd Function\r\n";
    let app_source = "Public total As Long\r\nSub Main()\r\n    Dim r As Long\r\n    r = Triple(2)\r\n    total = r\r\nEnd Sub\r\n";
    let mut lib = manifest(&[("LibMod", ModuleKind::Procedural, lib_source)]);
    lib.project_name = "LibProj".into();
    let mut app = manifest(&[("AppMod", ModuleKind::Procedural, app_source)]);
    app.project_name = "AppProj".into();
    app.references = vec![ProjectReference::Project {
        referenced_project_name: "LibProj".into(),
    }];
    app.reference_projects = vec![ReferencedProjectManifest {
        project_name: "LibProj".into(),
        project_kind: ProjectKind::Library,
        modules: lib.modules.clone(),
        conditional_constants: BTreeMap::new(),
        conditional_compilation_target: None,
    }];
    let cores =
        calcvba_bind::bind_projects_with_source_map(&[lib.clone(), app.clone()], &NullTypeLibs)
            .expect("bind");
    let compiled: Vec<Compiled> = cores
        .iter()
        .zip([(lib, lib_source), (app, app_source)])
        .map(|(core, (manifest, source))| {
            let (program, map) =
                elaborate_with_source_map(core, &ElaborateOptions::default()).expect("elaborate");
            Compiled {
                program,
                map: map.expect("source map"),
                sources: vec![source.to_string()],
                manifest,
            }
        })
        .collect();
    let (services, printed) = printing_host();
    let mut vm = Vm3::link(&[&compiled[0].program, &compiled[1].program], &*services).unwrap();
    vm.enable_debugging(&[Some(&compiled[0].map), Some(&compiled[1].map)])
        .unwrap();
    assert!(vm.set_breakpoint(compiled[0].breakpoint("Triple", "Triple = x * 3")));
    let mut in_main = compiled[1].breakpoint("Main", "total = r");
    in_main.unit = 1;
    assert!(vm.set_breakpoint(in_main));
    stopped(
        vm.debug_call(1, compiled[1].func("Main"), Vec::new(), DebugStep::Continue)
            .unwrap(),
    );
    // Stopped in the referenced project, called from the referencing one.
    let frame = vm.debug_frames()[0];
    assert_eq!(frame.at.unit, 0);
    assert_eq!(
        compiled[0]
            .watch(&mut vm, &frame, "x * 10 + libCount")
            .as_i32(),
        Some(21)
    );
    stopped(vm.debug_resume(DebugStep::Continue).unwrap());
    // Stopped in the referencing project: the referenced project's procedures.
    let frame = vm.debug_frames()[0];
    assert_eq!(frame.at, in_main);
    assert_eq!(
        compiled[1].watch(&mut vm, &frame, "Triple(r)").as_i32(),
        Some(18)
    );
    // (A referenced project's Public module variables do not bind in a referencing project
    // yet, in ordinary code either, so the input does not use libCount here.)
    compiled[1]
        .immediate(&mut vm, &frame, "? Triple(1) + r: r = r + 1")
        .unwrap();
    assert_eq!(printed.take(), [" 9 "]);
    vm.clear_breakpoints();
    finished(vm.debug_resume(DebugStep::Continue).unwrap());
    assert_eq!(vm.slot(0).and_then(|v| v.as_i32()), Some(7));
}

#[test]
fn debugger_input_runs_in_a_module_renamed_by_its_vb_name() {
    // cvr1 finding 8: the module is found by its place in the project, not by name.
    let source = format!("Attribute VB_Name = \"Logical\"\r\n{FRAME_PROGRAM}");
    let compiled = module(&source);
    let services = NullHostServices::new(HostPolicy::default());
    let mut vm = Vm3::link(&[&compiled.program], &services).unwrap();
    vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
    assert!(vm.set_breakpoint(compiled.breakpoint("Main", "Bump r")));
    stopped(
        vm.debug_call(0, compiled.func("Main"), Vec::new(), DebugStep::Continue)
            .unwrap(),
    );
    let frame = vm.debug_frames()[0];
    assert_eq!(
        compiled.watch(&mut vm, &frame, "r + a(2)").as_i32(),
        Some(10)
    );
    let Err(calcvba_bind::frame_code::FrameCompileError::Compile(error)) =
        compiled.in_frame(&frame, calcvba_bind::frame_code::FrameInput::Watch("r +"))
    else {
        panic!("compiled");
    };
    assert_eq!(error.offset, Some(3));
    vm.debug_abandon();
}

#[test]
fn a_source_map_from_another_compilation_is_refused() {
    // cvr1 finding 7: an old map on a recompiled program would put breakpoints on other code.
    let compiled = module(EDIT_PROGRAM);
    let inserted = module(&EDIT_PROGRAM.replace(
        "    total = Twice(1)\r\n",
        "    total = Twice(1)\r\n    total = total + 1\r\n",
    ));
    let services = NullHostServices::new(HostPolicy::default());
    let mut vm = Vm3::link(&[&inserted.program], &services).unwrap();
    assert!(vm.enable_debugging(&[Some(&compiled.map)]).is_err());
    vm.enable_debugging(&[Some(&inserted.map)]).unwrap();
    // An edit's map must be the edited program's too.
    let edited = module(&EDIT_PROGRAM.replace("v * 2", "v * 3"));
    let error = vm
        .debug_replace_program(0, edited.program.clone(), &inserted.map)
        .unwrap_err();
    assert!(
        matches!(error, calcvba_vm3::debug::EditError::Malformed(_)),
        "{error:?}"
    );
}

#[test]
#[cfg_attr(target_family = "wasm", ignore = "needs a thread")]
fn a_pause_interrupts_a_loop_with_no_statements() {
    // cvr1 finding 6: a loop whose body runs no statement still stops for a pause, on the
    // lines the VBE steps through in it (Q3b supplement).
    for (source, lines) in [
        ("Do While True\r\n    Loop", &["Do While True", "Loop"][..]),
        ("Do\r\n    Loop Until n = 0", &["Loop Until n = 0"][..]),
        ("While n > 0\r\n    Wend", &["While n > 0", "Wend"][..]),
        ("For i = 1 To 2000000000\r\n    Next i", &["Next i"][..]),
    ] {
        let source = format!(
            "Public n As Long\r\nSub Main()\r\n    Dim i As Long\r\n    n = 1\r\n    {source}\r\nEnd Sub\r\n"
        );
        let compiled = module(&source);
        let services = NullHostServices::new(HostPolicy::default());
        // The budget ends the run if the pause is never taken.
        let mut vm =
            Vm3::link_with_budget(&[&compiled.program], &services, Some(100_000_000)).unwrap();
        let pause = vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
        let request_later = || {
            let pause = pause.clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(20));
                pause.request();
            })
        };
        let requester = request_later();
        let outcome = vm.debug_call(0, compiled.func("Main"), Vec::new(), DebugStep::Continue);
        requester.join().unwrap();
        let stop = stopped(outcome.unwrap_or_else(|error| panic!("{source}: {error:?}")));
        assert_eq!(stop.reason, StopReason::Pause, "{source}");
        assert!(
            lines.contains(&compiled.stop_text(&stop).as_str()),
            "{source}"
        );
        assert_eq!(vm.debug_frames()[0].at, stop.at);
        // Continuing runs the loop on from there until the next pause.
        let requester = request_later();
        let outcome = vm.debug_resume(DebugStep::Continue);
        requester.join().unwrap();
        let again = stopped(outcome.unwrap_or_else(|error| panic!("{source}: {error:?}")));
        assert_eq!(again.reason, StopReason::Pause, "{source}");
        assert!(
            lines.contains(&compiled.stop_text(&again).as_str()),
            "{source}"
        );
        vm.debug_abandon();
    }
    // A loop that runs a statement takes the pause at a statement entry, as before.
    let compiled = module(
        "Public n As Long\r\nSub Main()\r\n    Do\r\n        n = (n + 1) Mod 7\r\n    Loop\r\nEnd Sub\r\n",
    );
    let services = NullHostServices::new(HostPolicy::default());
    let mut vm = Vm3::link_with_budget(&[&compiled.program], &services, Some(100_000_000)).unwrap();
    let pause = vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
    let requester = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(20));
        pause.request();
    });
    let outcome = vm.debug_call(0, compiled.func("Main"), Vec::new(), DebugStep::Continue);
    requester.join().unwrap();
    let stop = stopped(outcome.unwrap());
    assert_eq!(stop.reason, StopReason::Pause);
    assert!(["n = (n + 1) Mod 7", "Loop"].contains(&compiled.stop_text(&stop).as_str()));
    vm.debug_abandon();
}

#[test]
fn breakpoints_and_watches_work_in_a_module_the_compiler_rewrites() {
    // The built-in Scripting support binds a rewritten copy of a module that calls
    // CreateObject; the debugger still works on the module's own text.
    let source = "Public total As Long\r\nSub Main()\r\n    Dim d As Object\r\n    Set d = CreateObject(\"Scripting.Dictionary\")\r\n    d.Add \"k\", 1\r\n    total = d.Count\r\nEnd Sub\r\n";
    let compiled = module(source);
    assert_eq!(
        compiled.map.modules[0].revision,
        calcvba_ir::source_map::SourceRevision::of(source)
    );
    let services = NullHostServices::new(HostPolicy::default());
    let mut vm = Vm3::link(&[&compiled.program], &services).unwrap();
    vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
    assert!(vm.set_breakpoint(compiled.breakpoint("Main", "total = d.Count")));
    let stop = stopped(
        vm.debug_call(0, compiled.func("Main"), Vec::new(), DebugStep::Continue)
            .unwrap(),
    );
    assert_eq!(compiled.stop_text(&stop), "total = d.Count");
    let frame = vm.debug_frames()[0];
    assert_eq!(
        compiled.watch(&mut vm, &frame, "d.Count + 10").as_i32(),
        Some(11)
    );
    finished(vm.debug_resume(DebugStep::Continue).unwrap());
    assert_eq!(vm.slot(0).and_then(|v| v.as_i32()), Some(1));
}

#[test]
fn debug_assert_suspends_at_its_line_when_its_condition_is_false() {
    // Office VBA reference, Assert method: "Conditionally suspends execution at the line where
    // the method appears" when the expression is False. Only a Boolean argument stops here
    // until the VBE's coercion of other values is observed (RUN-ON-WINDOWS Q4b).
    let source = "Public mark As Long\r\nSub Main()\r\n    Dim i As Long\r\n    For i = 1 To 3\r\n        Debug.Assert i < 3\r\n        mark = mark + i\r\n    Next i\r\n    Debug.Assert True\r\n    Debug.Assert mark = 6\r\nEnd Sub\r\n";
    let compiled = module(source);
    // A line breakpoint on the Assert binds to the statement's entry, before its condition.
    let revision = calcvba_ir::source_map::SourceRevision::of(source);
    let calcvba_ir::source_map::SourceResolution::Bound(bound) =
        compiled.map.resolve_line("Mod1", revision, 5)
    else {
        panic!("line 5 binds");
    };
    assert_eq!(
        compiled.map.statement(bound.at).unwrap().kind,
        calcvba_ir::source_map::StatementKind::Statement
    );
    let services = NullHostServices::new(HostPolicy::default());
    let mut vm = Vm3::link(&[&compiled.program], &services).unwrap();
    vm.enable_debugging(&[Some(&compiled.map)]).unwrap();
    let stop = stopped(
        vm.debug_call(0, compiled.func("Main"), Vec::new(), DebugStep::Continue)
            .unwrap(),
    );
    assert_eq!(stop.reason, StopReason::Assert);
    assert_eq!(compiled.stop_text(&stop), "Debug.Assert i < 3");
    let frame = vm.debug_frames()[0];
    assert_eq!(long(read(&vm, &compiled, &frame, "i")), 3);
    assert_eq!(vm.debug_global(0, 0).and_then(Variant::as_i32), Some(3));
    finished(vm.debug_resume(DebugStep::Continue).unwrap());
    assert_eq!(vm.slot(0).and_then(|v| v.as_i32()), Some(6));
}
