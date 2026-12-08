//! `run`: a public procedure of a standard module, run on the thread that
//! handles requests (the service's VBA thread), with its `Debug.Print`
//! output captured rather than written to stdout, which carries the
//! protocol.
//!
//! One session lasts while the workspace snapshot and the backend stay the
//! same, so module-level variables keep their values from run to run, as in
//! the VBE until an edit; any edit starts the next run on a fresh session.

use std::sync::{Arc, Mutex};

use calcvba_hal::{
    adapters::builder::HostBuilder,
    callbacks::HostCallbacks,
    model::{HostPolicy, native_host_profile},
};
use calcvba_host::{Backend, Error, Module, OwnedSession, ProcedureKind, Visibility};
use calcvba_language_service::{ProjectId, Solution};
use calcvba_runtime::{VarType, Variant};
use serde_json::{Value, json};

use crate::protocol::codes;
use crate::server::{Failure, fail};

/// The text each `Debug.Print` wrote, in order.
#[derive(Default)]
struct Captured {
    lines: Mutex<Vec<String>>,
}

impl Captured {
    fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.lines.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

/// The host callbacks of a run, with no window: `Debug.Print` is captured,
/// `MsgBox` answers its default button and `InputBox` its default text.
struct RunCallbacks(Arc<Captured>);

/// The button `MsgBox` returns when Enter is pressed: the `vbDefaultButton`
/// one of the `buttons` group, or the first when the group has fewer.
fn default_button(style: i32) -> i32 {
    const OK: i32 = 1;
    const CANCEL: i32 = 2;
    const ABORT: i32 = 3;
    const RETRY: i32 = 4;
    const IGNORE: i32 = 5;
    const YES: i32 = 6;
    const NO: i32 = 7;
    let buttons: &[i32] = match style & 7 {
        1 => &[OK, CANCEL],
        2 => &[ABORT, RETRY, IGNORE],
        3 => &[YES, NO, CANCEL],
        4 => &[YES, NO],
        5 => &[RETRY, CANCEL],
        _ => &[OK],
    };
    let index = ((style >> 8) & 3) as usize;
    buttons.get(index).copied().unwrap_or(buttons[0])
}

impl HostCallbacks for RunCallbacks {
    fn on_msg_box(&self, _prompt: &str, style: i32) -> i32 {
        default_button(style)
    }

    fn on_input_box(&self, _prompt: &str, default: &str) -> String {
        default.to_string()
    }

    fn on_status_bar(&self, _text: &str) {}

    fn on_debug_print(&self, text: &str) {
        self.0
            .lines
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(text.to_string());
    }
}

struct Live {
    project: ProjectId,
    snapshot: u64,
    backend: Backend,
    session: OwnedSession,
    output: Arc<Captured>,
}

/// The session `run` keeps between requests.
#[derive(Default)]
pub(crate) struct Runner {
    live: Option<Live>,
}

/// What `run` was asked.
pub(crate) struct RunRequest<'a> {
    pub project: ProjectId,
    pub module: &'a str,
    pub procedure: &'a str,
    pub arguments: Vec<Variant>,
    pub backend: Backend,
    pub max_steps: u64,
}

impl Runner {
    /// Run `request` in `solution`'s current texts.
    pub(crate) fn run(
        &mut self,
        solution: &Solution,
        request: RunRequest<'_>,
    ) -> Result<Value, Failure> {
        let live = self.session(solution, request.project, request.backend)?;
        let procedure = live
            .session
            .procedures()
            .find(|p| {
                p.visibility == Visibility::Public
                    && p.module.eq_ignore_ascii_case(request.module)
                    && p.name.eq_ignore_ascii_case(request.procedure)
                    && matches!(p.kind, ProcedureKind::Sub | ProcedureKind::Function)
            })
            .map(|p| p.kind)
            .ok_or_else(|| {
                fail(
                    codes::SYMBOL_NOT_FOUND,
                    format!(
                        "no public Sub or Function `{}` in standard module `{}`",
                        request.procedure, request.module
                    ),
                )
            })?;
        let handle = live
            .session
            .bind(request.module, request.procedure, procedure)
            .map_err(run_failure)?;
        live.output.take();
        let result = live
            .session
            .call_bound(&handle, &request.arguments, request.max_steps);
        let output = live.output.take();
        let (result, error) = match result {
            Ok(value) if procedure == ProcedureKind::Function => (value_json(&value), Value::Null),
            Ok(_) => (Value::Null, Value::Null),
            Err(Error::Runtime {
                number,
                description,
                vba_source,
            }) => (
                Value::Null,
                json!({"number": number, "description": description, "source": vba_source}),
            ),
            Err(error) => return Err(run_failure(error)),
        };
        Ok(json!({
            "output": output,
            "result": result,
            "error": error,
            "backend": backend_name(request.backend),
        }))
    }

    /// The live session for `project` at `solution`'s snapshot, compiled
    /// afresh when the snapshot, project or backend changed.
    fn session(
        &mut self,
        solution: &Solution,
        project: ProjectId,
        backend: Backend,
    ) -> Result<&Live, Failure> {
        let current = self.live.as_ref().is_some_and(|live| {
            live.project == project
                && live.snapshot == solution.snapshot()
                && live.backend == backend
        });
        if !current {
            self.live = None;
            let output = Arc::new(Captured::default());
            let host = HostBuilder::new()
                .profile(native_host_profile())
                .policy(HostPolicy::native())
                .callbacks(Arc::new(RunCallbacks(output.clone())))
                .build();
            let typelibs = solution.type_libraries();
            let module = Module::load_project_graph_with_portability(
                &solution.compiler_closure(project),
                &*typelibs,
                solution.portability_mode(project),
            )
            .map_err(run_failure)?
            .with_host(host);
            let session = module.into_session(backend).map_err(run_failure)?;
            self.live = Some(Live {
                project,
                snapshot: solution.snapshot(),
                backend,
                session,
                output,
            });
        }
        Ok(self.live.as_ref().expect("a live session"))
    }
}

/// `backend`'s value: `vm3` (the default) or `jit`.
pub(crate) fn backend_arg(value: Option<&str>) -> Result<Backend, Failure> {
    match value {
        None | Some("vm3") => Ok(Backend::Interpreter),
        Some("jit") => Ok(Backend::Jit),
        Some(other) => Err(fail(
            codes::INVALID_ARGS,
            format!("`backend` is `vm3` or `jit`, not `{other}`"),
        )),
    }
}

fn backend_name(backend: Backend) -> &'static str {
    match backend {
        Backend::Interpreter => "vm3",
        Backend::Jit => "jit",
    }
}

/// A JSON argument as the Variant `Application.Run` would pass: a whole
/// number in Long's range a Long, another number a Double, a string a
/// String, true/false a Boolean, null Null.
pub(crate) fn argument(value: &Value) -> Result<Variant, Failure> {
    match value {
        Value::Null => Ok(Variant::null()),
        Value::Bool(b) => Ok(Variant::from_bool(*b)),
        Value::String(s) => Ok(Variant::from_string(s.as_str())),
        Value::Number(n) => match n.as_i64().and_then(|i| i32::try_from(i).ok()) {
            Some(i) => Ok(Variant::from_i32(i)),
            None => n
                .as_f64()
                .map(Variant::from_f64)
                .ok_or_else(|| fail(codes::INVALID_ARGS, format!("{n} is not a VBA number"))),
        },
        _ => Err(fail(
            codes::INVALID_ARGS,
            "an argument is a number, string, boolean or null",
        )),
    }
}

fn value_json(value: &Variant) -> Value {
    let vartype = match value.vtype() {
        VarType::ArrayVariant => "Array".to_string(),
        other => format!("{other:?}"),
    };
    json!({"vartype": vartype, "text": calcvba_runtime::print_display_text(value)})
}

fn run_failure(error: Error) -> Failure {
    let code = match error {
        Error::Compile(_) => codes::COMPILE_FAILED,
        Error::UnknownProcedure(_) => codes::SYMBOL_NOT_FOUND,
        Error::ArgumentMismatch => codes::INVALID_ARGS,
        _ => codes::RUN_FAILED,
    };
    fail(code, error.to_string())
}

#[cfg(test)]
mod tests {
    use super::default_button;

    #[test]
    fn msgbox_answers_its_default_button() {
        assert_eq!(default_button(0), 1); // vbOKOnly: vbOK
        assert_eq!(default_button(4), 6); // vbYesNo: vbYes
        assert_eq!(default_button(4 + 256), 7); // vbDefaultButton2: vbNo
        assert_eq!(default_button(3 + 512), 2); // vbYesNoCancel, button 3: vbCancel
        assert_eq!(default_button(1 + 512), 1); // no third button: the first
        assert_eq!(default_button(2 + 16), 3); // vbCritical is not a button
    }
}
