//! The record of requests about objects outside the project (`calcvba_hal::outside`): VM3 and the
//! JIT leave the same one, and the last failure is kept without asking.
use calcvba_differential::{Executor, run_with_engine_setup};
use calcvba_hal::outside::{OutsideCall, OutsideRequest, SourceBinding, route::Decider};
use calcvba_hal::{AuditHandle, AuditSnapshot, CallRecording, PolicyHost, PolicyMode};
use std::cell::RefCell;

fn log_of(
    executor: Executor,
    mode: PolicyMode,
    recording: CallRecording,
    source: &str,
) -> AuditSnapshot {
    let log: RefCell<Option<AuditHandle>> = RefCell::new(None);
    let outcome = run_with_engine_setup(executor, source, &|engine| {
        engine.set_hal_profile(calcvba_hal::model::native_host_profile());
        engine.set_host_policy(calcvba_hal::HostPolicy::native());
        engine.wrap_host_services(|inner| {
            let policy = PolicyHost::with_mode(inner, mode);
            policy.audit().record_calls(recording);
            *log.borrow_mut() = Some(policy.audit());
            policy.into_host()
        });
    });
    assert!(
        outcome.unsupported.is_none(),
        "{executor:?}: {:?}",
        outcome.unsupported
    );
    assert!(!outcome.raised, "{executor:?}: {:?}", outcome.result);
    log.borrow().as_ref().expect("the policy host").drain()
}

/// The snapshot both engines leave.
fn both(mode: PolicyMode, recording: CallRecording, source: &str) -> AuditSnapshot {
    let vm3 = log_of(Executor::Vm3, mode, recording, source);
    let jit = log_of(Executor::Jit, mode, recording, source);
    assert_eq!(vm3, jit, "VM3 and the JIT leave different records");
    vm3
}

fn at(call: &OutsideCall) -> (&str, u32) {
    let location = call.location.as_ref().expect("a source location");
    (location.module.as_str(), location.line)
}

#[test]
fn a_class_that_does_not_exist_is_explained_without_asking() {
    let log = both(
        PolicyMode::Full,
        CallRecording::LastFailure,
        "Public n As Long\nSub Main()\n    On Error Resume Next\n    Dim o As Object\n    \
         Set o = CreateObject(\"No.Such.Class\")\n    n = Err.Number\nEnd Sub\n",
    );
    assert!(log.calls.is_empty(), "off by default: {:?}", log.calls);
    let failure = log.last_failure.expect("the last failure is always kept");
    assert_eq!(failure.request, OutsideRequest::Create);
    assert_eq!(failure.class.as_deref(), Some("No.Such.Class"));
    assert_eq!(failure.binding, Some(SourceBinding::Late));
    assert_eq!(failure.error.as_ref().map(|error| error.number), Some(429));
    assert_eq!(at(&failure), ("Main", 5));
    assert!(
        failure
            .to_string()
            .starts_with("Main line 5: create No.Such.Class (late bound): error 429"),
        "{failure}"
    );
}

#[test]
fn guarded_is_named_as_the_layer_that_decided() {
    let log = both(
        PolicyMode::Safe,
        CallRecording::LastFailure,
        "Sub Main()\n    On Error Resume Next\n    Dim o As Object\n    \
         Set o = GetObject(\"/home/someone/secret.xlsx\", \"Excel.Application\")\nEnd Sub\n",
    );
    let failure = log.last_failure.expect("a failure");
    assert_eq!(failure.request, OutsideRequest::Get);
    assert_eq!(failure.decided_by, Decider::Policy);
    assert_eq!(failure.class.as_deref(), Some("Excel.Application"));
    assert_eq!(failure.route, None);
    assert!(
        !format!("{failure:?} {failure}").contains("secret"),
        "a path is private: {failure:?}"
    );
}

/// The portable classes exist off Windows only; there the system's own classes answer.
#[cfg(not(windows))]
mod portable {
    use super::*;
    use calcvba_com::call::ComCallKind;
    use calcvba_hal::outside::route::Route;

    const FILES: &str = "Public n As Long\nPublic s As String\nSub Main()\n    \
        Dim fso As Object\n    Set fso = CreateObject(\"Scripting.FileSystemObject\")\n    \
        s = fso.GetFileName(\"private name.txt\")\n    On Error Resume Next\n    \
        fso.NoSuchMember 1, \"private\"\n    n = Err.Number\nEnd Sub\n";

    #[test]
    fn each_call_is_recorded_when_asked_and_without_its_values() {
        let log = both(PolicyMode::Full, CallRecording::All, FILES);
        let made = &log.calls[0];
        assert_eq!(made.request, OutsideRequest::Create);
        assert_eq!(made.route, Some(Route::PortableClass));
        assert_eq!(made.error, None);
        assert_eq!(at(made), ("Main", 5));

        let called = &log.calls[1];
        assert_eq!(called.request, OutsideRequest::Call);
        assert_eq!(called.class.as_deref(), Some("FileSystemObject"));
        assert_eq!(called.member.as_deref(), Some("GetFileName"));
        assert_eq!(called.route, Some(Route::PortableClass));
        assert_eq!(called.decided_by, Decider::Engine);
        assert_eq!(called.arguments.len(), 1);
        assert_eq!(called.arguments[0].vartype, Some(8));
        assert_eq!(called.arguments[0].value, None);
        assert_eq!(at(called), ("Main", 6));

        let failed = &log.calls[2];
        assert_eq!(failed.member.as_deref(), Some("NoSuchMember"));
        assert_eq!(failed.kind, Some(ComCallKind::Method));
        assert_eq!(failed.error.as_ref().map(|error| error.number), Some(438));
        assert_eq!(at(failed), ("Main", 8));
        assert_eq!(log.last_failure.as_ref(), Some(failed));
        assert_eq!(log.calls.len(), 3);
        assert!(!format!("{:?}", log.calls).contains("private"));
    }

    #[test]
    fn argument_values_are_recorded_only_on_request() {
        let log = both(PolicyMode::Full, CallRecording::AllWithValues, FILES);
        assert_eq!(
            log.calls[1].arguments[0].value.as_deref(),
            Some("private name.txt")
        );
        assert_eq!(log.calls[2].arguments[0].value.as_deref(), Some("1"));
    }

    /// The statement a request belongs to is its own line after a call into another module's
    /// procedure, inside a block and after a line continuation.
    #[test]
    fn the_line_is_the_statement_that_asked() {
        let log = both(
            PolicyMode::Full,
            CallRecording::All,
            "Sub Main()\n    Dim fso As Object, i As Long\n    \
             Set fso = _\n        CreateObject(\"Scripting.FileSystemObject\")\n    \
             For i = 1 To 1\n        If Inner(fso) = \"a\" Then\n            \
             Debug.Print fso.GetFileName(\"b\") & Inner(fso) & fso.GetFileName(\"c\")\n        \
             End If\n    Next i\nEnd Sub\nFunction Inner(fso As Object) As String\n    \
             Inner = fso.GetFileName(\"a\")\nEnd Function\n",
        );
        let lines: Vec<u32> = log.calls.iter().map(|call| at(call).1).collect();
        assert_eq!(lines, [3, 12, 7, 12, 7]);
    }

    #[test]
    fn a_loop_over_an_object_without_items_is_recorded() {
        let log = both(
            PolicyMode::Full,
            CallRecording::LastFailure,
            "Sub Main()\n    Dim v As Variant, fso As Object\n    \
             Set fso = CreateObject(\"Scripting.FileSystemObject\")\n    \
             On Error Resume Next\n    For Each v In fso\n    Next v\nEnd Sub\n",
        );
        let failure = log.last_failure.expect("a failure");
        assert_eq!(failure.request, OutsideRequest::Enumerate);
        assert_eq!(failure.class.as_deref(), Some("FileSystemObject"));
        assert_eq!(failure.binding, None);
        assert_eq!(at(&failure), ("Main", 5));
    }

    /// The log keeps a bounded number of requests, the most recent ones.
    #[test]
    fn the_log_is_bounded() {
        let log = both(
            PolicyMode::Full,
            CallRecording::All,
            "Sub Main()\n    Dim fso As Object, i As Long, s As String\n    \
             Set fso = CreateObject(\"Scripting.FileSystemObject\")\n    \
             For i = 1 To 300\n        s = fso.GetFileName(\"a\")\n    Next i\nEnd Sub\n",
        );
        assert_eq!(log.calls.len(), 256);
        assert_eq!(log.dropped_calls, 45);
        assert_eq!(log.calls.last().map(|call| call.seq), Some(301));
    }

    /// The report made before a run says of each request what the record of the run says: where
    /// it is, how it was bound, the route it took and the error it raised.
    #[test]
    fn the_report_agrees_with_the_run() {
        use calcvba_symbol::portability::{
            Host, OutsideRequest as Said, OutsideRoute, OutsideUse, source_manifest,
        };

        let programs = [
            FILES,
            "Sub Main()\n    On Error Resume Next\n    Dim o As Object, p As Object\n    \
             Set o = CreateObject(\"No.Such.Class\")\n    \
             Set o = CreateObject(\"Outlook.\" & \"Application\")\n    \
             Set p = GetObject(, \"Word.Application\")\n    \
             Set p = GetObject(\"\", \"Scripting.FileSystemObject\")\n    \
             Set p = GetObject(\"\", \"No.Such.Class\")\n    \
             Set p = GetObject(\"/no/such/file.docx\")\n    \
             Set p = GetObject(\"winmgmts:\")\n    \
             Set p = GetObject(\"new:{1C3B4210-F441-11CE-B9EA-00AA006B1A69}\")\nEnd Sub\n",
            "Sub Main()\n    Dim re As Object, m As Variant, n As Long\n    \
             Set re = CreateObject(\"VBScript.RegExp\")\n    re.Pattern = \"a\"\n    \
             re.Global = True\n    For Each m In re.Execute(\"aaa\")\n        \
             n = n + m.Length\n    Next m\n    Dim st As Object\n    \
             Set st = CreateObject(\"ADODB.Stream\")\n    st.Type = 2\n    st.Open\n    \
             st.WriteText Data:=\"x\"\n    st.Position = 0\n    n = n + Len(st.ReadText())\n    \
             CallByName st, \"Close\", 1\nEnd Sub\n",
            "Sub Main()\n    Dim name As String, o As Object, x As Object\n    \
             name = Mid$(\"xSystem.Collections.ArrayList\", 2)\n    \
             Set o = CreateObject(name)\n    o.Add 1\n    \
             Set x = CreateObject(\"MSXML2.DOMDocument.6.0\")\n    \
             Debug.Print x.loadXML(\"<a/>\")\n    Set x = o\n    Debug.Print x.Count\nEnd Sub\n",
        ];
        let mut compared = 0;
        for source in programs {
            let report = calcvba_bind::portability::check_source_projects(
                &[source_manifest("Main", source)],
                Host::current(),
            )
            .expect("a report");
            assert!(report.effects_complete, "{source}");
            let log = both(PolicyMode::Full, CallRecording::All, source);
            for call in &log.calls {
                let (_, line) = at(call);
                let request = match call.request {
                    OutsideRequest::Create => Said::Create,
                    OutsideRequest::Get => Said::Get,
                    OutsideRequest::ApplicationObject => Said::ApplicationObject,
                    OutsideRequest::Call => Said::Call,
                    OutsideRequest::Enumerate => Said::Enumerate,
                    OutsideRequest::Subscribe => Said::Subscribe,
                };
                let said: Vec<&OutsideUse> = report
                    .outside
                    .iter()
                    .filter(|said| {
                        said.request == request
                            && said.sites.iter().any(|site| site.line == Some(line))
                            && (said.member.is_none()
                                || request == Said::Call && said.member == call.member)
                    })
                    .collect();
                let [said] = said[..] else {
                    // An enumeration of what another call gives has no class to report.
                    assert_eq!(request, Said::Enumerate, "{call}: {said:?}");
                    continue;
                };
                compared += 1;
                assert_eq!(
                    said.early,
                    call.binding.map(|binding| binding == SourceBinding::Early),
                    "{call}: {said:?}"
                );
                assert_eq!(
                    said.arguments.len(),
                    call.arguments.len(),
                    "{call}: {said:?}"
                );
                if let Some(route) = said.route {
                    assert_eq!(route, OutsideRoute::PortableClass, "{call}: {said:?}");
                    assert_eq!(call.route, Some(Route::PortableClass), "{call}: {said:?}");
                }
                if said.support.is_some() {
                    assert_eq!(
                        said.error,
                        call.error.as_ref().map(|error| error.number),
                        "{call}: {said:?}"
                    );
                }
            }
        }
        assert!(compared >= 24, "{compared} requests compared");
    }

    #[test]
    fn a_late_call_has_a_class_only_when_every_assignment_gives_it_the_same_one() {
        use calcvba_symbol::portability::{Host, source_manifest};

        let source = "Sub Main(given As Object)\n    On Error Resume Next\n    \
            Dim a As Object, b As Object, c As Object\n    \
            Set a = CreateObject(\"Word.Application\")\n    a.Quit\n    Set a = Nothing\n    \
            Set b = CreateObject(\"Word.Application\")\n    \
            Set b = CreateObject(\"Excel.Application\")\n    b.Quit\n    \
            Set c = given\n    c.Quit\n    given.Quit\nEnd Sub\n";
        let report = calcvba_bind::portability::check_source_projects(
            &[source_manifest("Main", source)],
            Host::Windows,
        )
        .expect("a report");
        let class = |line| {
            let said = report
                .outside
                .iter()
                .find(|said| said.sites.iter().any(|site| site.line == Some(line)))
                .expect("a call");
            assert!(said.sites[0].handles_errors);
            said.class.as_deref()
        };
        assert_eq!(class(5), Some("Word.Application"));
        assert_eq!([class(9), class(11), class(12)], [None; 3]);
    }
}
