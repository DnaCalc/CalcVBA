//! `Debug.Print` and bare `Print` route through the HAL host callbacks on the
//! clean stack (binder → VM3/JIT → calcvba-lib → HAL diagnostics/console callback).
//! `Debug.Print`'s output list follows the Print method page: `;` or a space keeps
//! the insertion point after the last character, `,` moves to the next 14-column
//! print zone, numbers carry a sign space and a trailing space, and a trailing
//! `;`/`,` keeps the line open for the next `Debug.Print`.

use std::sync::{Arc, Mutex};

use calcvba_engine::{Engine, HostConfig, RuntimeProfileId};
use calcvba_hal::callbacks::HostCallbacks;

#[derive(Default)]
struct ConsoleCallbacks {
    console_lines: Mutex<Vec<String>>,
    debug_lines: Mutex<Vec<String>>,
}

impl ConsoleCallbacks {
    fn console_output(&self) -> Vec<String> {
        self.console_lines.lock().expect("console lock").clone()
    }
    fn debug_output(&self) -> Vec<String> {
        self.debug_lines.lock().expect("debug lock").clone()
    }
}

impl HostCallbacks for ConsoleCallbacks {
    fn on_msg_box(&self, _prompt: &str, style: i32) -> i32 {
        style.max(1)
    }
    fn on_input_box(&self, _prompt: &str, default: &str) -> String {
        default.to_string()
    }
    fn on_status_bar(&self, _text: &str) {}

    fn on_console_print(&self, text: &str) -> bool {
        self.console_lines
            .lock()
            .expect("console lock")
            .push(text.to_string());
        true
    }
    fn on_debug_print(&self, text: &str) {
        self.debug_lines
            .lock()
            .expect("debug lock")
            .push(text.to_string());
    }
}

fn run(source: &str, jit_requested: bool, callbacks: Arc<dyn HostCallbacks>) -> Result<(), String> {
    let mut engine = Engine::new(if jit_requested {
        HostConfig::jit()
    } else {
        HostConfig::vm3()
    });
    engine.set_runtime_profile(RuntimeProfileId::WindowsStdio);
    engine.set_host_callbacks(Some(callbacks));
    engine
        .execute_source_with_variant_snapshot_clean(source)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[test]
fn debug_print_routes_to_host_debug_callback() {
    let callbacks = Arc::new(ConsoleCallbacks::default());
    run(
        "Sub Main()\nDebug.Print \"trace\"\nEnd Sub",
        false,
        callbacks.clone(),
    )
    .expect("Debug.Print should execute");
    assert_eq!(callbacks.debug_output(), vec!["trace".to_string()]);
    assert!(callbacks.console_output().is_empty());
}

/// One `Sub Main` body per row and the Immediate lines it prints, on VM3 and the JIT.
const PRINT_LIST_ROWS: &[(&str, &[&str])] = &[
    ("Debug.Print \"a\"; \"b\"", &["ab"]),
    ("Debug.Print \"a\" \"b\"", &["ab"]),
    ("Debug.Print 1; 2", &[" 1  2 "]),
    ("Debug.Print -3; \"z\"", &["-3 z"]),
    ("Debug.Print 42", &[" 42 "]),
    ("Debug.Print \"x\";\nDebug.Print \"y\"", &["xy"]),
    ("Debug.Print \"x\";", &["x"]),
    ("Debug.Print \"a\", \"b\"", &["a             b"]),
    ("Debug.Print 1, 2", &[" 1             2 "]),
    (
        "Debug.Print \"a\", 1, True",
        &["a              1            True"],
    ),
    (
        "Debug.Print \"[\" & Format$(1) & \"]\"; Tab(20); \"t\"; Spc(3); \"s\"",
        &["[1]                t   s"],
    ),
    ("Debug.Print", &[""]),
    ("Debug.Print , \"a\"", &["              a"]),
    (
        "Debug.Print \"a\",\nDebug.Print \"b\"",
        &["a             b"],
    ),
    ("Debug.Print \"x\";\nDebug.Print Tab(5); \"y\"", &["x   y"]),
    ("Debug.Print \"abc\"; Tab(2); \"x\"", &["abc", " x"]),
    ("Debug.Print \"a\"; Tab; \"b\"", &["a             b"]),
    ("Dim x As Long\nx = 5\nDebug.Print \"x=\"; x", &["x= 5 "]),
];

#[test]
fn debug_print_follows_print_list_rules_on_vm3_and_jit() {
    for (body, expected) in PRINT_LIST_ROWS {
        let source = format!("Sub Main()\n{body}\nEnd Sub");
        for jit in [false, true] {
            let callbacks = Arc::new(ConsoleCallbacks::default());
            run(&source, jit, callbacks.clone())
                .unwrap_or_else(|e| panic!("jit={jit} {body:?}: {e}"));
            assert_eq!(
                callbacks.debug_output(),
                expected
                    .iter()
                    .map(|line| line.to_string())
                    .collect::<Vec<_>>(),
                "jit={jit} {body:?}"
            );
        }
    }
}

#[test]
fn debug_print_semicolon_items_are_not_dropped() {
    // Regression: `;` used to end the bare arg list, so `Debug.Print "x="; x`
    // silently dropped `x` and printed only "x=". Both items must now render.
    let callbacks = Arc::new(ConsoleCallbacks::default());
    run(
        "Sub Main()\nDim x As Long\nx = 5\nDebug.Print \"x=\"; x\nEnd Sub",
        false,
        callbacks.clone(),
    )
    .expect("semicolon Debug.Print should execute");
    let out = callbacks.debug_output();
    assert_eq!(out.len(), 1, "one Debug.Print line: {out:?}");
    assert!(out[0].contains("x="), "first item present: {out:?}");
    assert!(
        out[0].contains('5'),
        "the item after ';' must not be dropped: {out:?}"
    );
}

#[test]
fn bare_print_routes_to_host_console_callback() {
    let callbacks = Arc::new(ConsoleCallbacks::default());
    run(
        "Sub Main()\nPrint \"hello\"\nEnd Sub",
        false,
        callbacks.clone(),
    )
    .expect("bare Print should execute");
    assert_eq!(callbacks.console_output(), vec!["hello".to_string()]);
    assert!(callbacks.debug_output().is_empty());
}

#[test]
fn debug_assert_evaluates_without_breaking_in_headless_runtime() {
    let callbacks = Arc::new(ConsoleCallbacks::default());
    // A failing assertion does not break (no debugger) and prints nothing.
    run(
        "Sub Main()\nDebug.Assert 1 = 2\nEnd Sub",
        false,
        callbacks.clone(),
    )
    .expect("Debug.Assert should be a no-op break in a headless run");
    assert!(callbacks.debug_output().is_empty());
    assert!(callbacks.console_output().is_empty());
}

#[test]
fn debug_assert_condition_is_evaluated_in_headless_runtime() {
    let callbacks = Arc::new(ConsoleCallbacks::default());
    let mut engine = Engine::new(HostConfig::vm3());
    engine.set_runtime_profile(RuntimeProfileId::WindowsStdio);
    engine.set_host_callbacks(Some(callbacks.clone()));
    let snap = engine
        .execute_source_with_variant_snapshot_clean(
            "Public touched As Long\n\
             Sub Main()\n\
                Debug.Assert MarkTouched()\n\
             End Sub\n\
             Function MarkTouched() As Boolean\n\
                touched = 7\n\
                MarkTouched = False\n\
             End Function\n",
        )
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(
        snap[0].as_i32(),
        Some(7),
        "Debug.Assert side effect: {snap:?}"
    );
    assert!(callbacks.debug_output().is_empty());
    assert!(callbacks.console_output().is_empty());
}

#[test]
fn jit_debug_print_executes_and_fires_host_callback() {
    // The JIT lowers CallNative DebugPrint through the same library path as
    // vm3 (bd-ivaha.37); it must not decline or silently fall back.
    let callbacks = Arc::new(ConsoleCallbacks::default());
    run(
        "Sub Main()\nDebug.Print \"x\"\nEnd Sub",
        true,
        callbacks.clone(),
    )
    .expect("JIT lowers Debug.Print through the shared library path");
    assert_eq!(callbacks.debug_output(), vec!["x".to_string()]);
}
