use calcvba_host::{Backend, Error, Module, ProcedureKind};
use calcvba_host_api::{
    self as api,
    object::{DynamicMemberCall, DynamicMemberKind as K},
};
use std::{cell::Cell, rc::Rc};
struct Services(Rc<Cell<usize>>);
impl api::HostObjectServices for Services {
    fn invoke_dynamic(
        &self,
        call: &DynamicMemberCall,
        args: &mut [api::Variant],
        _: &mut api::TypedContext,
    ) -> Result<api::Variant, api::TypedFault> {
        self.0.set(self.0.get() + 1);
        match call.name.as_deref() {
            Some("Bump") => {
                assert!(matches!(call.kind, K::Method | K::Get));
                assert_eq!(args.len(), 2);
                assert!(call.arguments.iter().all(|a| a.by_ref));
                assert_eq!(call.arguments[1].alias, 0);
                assert_eq!(args[0].as_i32(), Some(2));
                args[0] = api::Variant::from_i32(17);
                Ok(api::Variant::from_i32(34))
            }
            Some("Named") => {
                assert_eq!(call.arguments[0].name.as_deref(), Some("second"));
                assert_eq!(call.arguments[1].name.as_deref(), Some("first"));
                Ok(api::Variant::from_i32(
                    args[0].as_i32().unwrap() * 10 + args[1].as_i32().unwrap(),
                ))
            }
            Some("Omitted") => {
                assert_eq!(args[1].as_error_code(), Some(0x80020004u32 as i32));
                Ok(args[2].clone())
            }
            Some("Fail") => {
                args[0] = api::Variant::from_i32(23);
                Err(api::TypedFault {
                    number: 1004,
                    description: "fixture failure".into(),
                    source: Some("owned.dynamic".into()),
                    help_file: None,
                    help_context: None,
                })
            }
            None => Ok(api::Variant::from_f64(41.0)),
            _ => panic!("unexpected member {:?}", call.name),
        }
    }
}
#[test]
fn dynamic_arguments_keep_actual_aliases_names_omissions_and_error_copyback() {
    let module = Module::load(
        "Api",
        r#"
Public Function Run(ByVal obj As Object) As String
    Dim x As Long
    x = 2
    Run = obj.Bump(x, x) & ":" & x
    Run = Run & ":" & obj.Named(second:=3, first:=2)
    Run = Run & ":" & obj.Omitted(1, , 7)
    Run = Run & ":" & (obj + 1#)
    On Error Resume Next
    obj.Fail x
    Run = Run & ":" & x & ":" & Err.Number & ":" & Err.Description & ":" & Err.Source
End Function
"#,
    )
    .unwrap();
    for backend in [Backend::Interpreter, Backend::Jit]
        .into_iter()
        .filter(|b| *b != Backend::Jit || cfg!(feature = "jit"))
    {
        let calls = Rc::new(Cell::new(0));
        let payload = Rc::new(());
        // SAFETY: payload retains the stable identity for the services' lifetime.
        let object = unsafe {
            api::HostObject::new_with_services(
                api::object::IDISPATCH,
                vec![],
                payload.clone(),
                Rc::as_ptr(&payload).cast(),
                Rc::new(Services(calls.clone())),
            )
        };
        let session = module.clone().into_session(backend).unwrap();
        let handle = session.bind("Api", "Run", ProcedureKind::Function).unwrap();
        let result = session
            .call_values(
                &handle,
                &[api::ValueSlot::Object(object.argument())],
                &mut api::TypedContext {
                    remaining_blocks: 1000,
                },
            )
            .unwrap();
        let api::Value::String(result) = result else {
            panic!("string")
        };
        assert_eq!(
            result.as_str(),
            "34:17:32:7:42:23:1004:fixture failure:owned.dynamic",
            "{backend:?}"
        );
        assert_eq!(calls.get(), 5);
    }
}

/// Waited for a person, whose next step may use a budget of its own.
struct Form;
impl api::HostObjectServices for Form {
    fn invoke_dynamic(
        &self,
        call: &DynamicMemberCall,
        _: &mut [api::Variant],
        context: &mut api::TypedContext,
    ) -> Result<api::Variant, api::TypedFault> {
        if call.name.as_deref() == Some("NextInput") {
            context.remaining_blocks = context.remaining_blocks.max(STEP);
        }
        Ok(api::Variant::empty())
    }
}

const STEP: u64 = 1_000;

#[test]
fn a_host_object_can_give_the_run_a_new_budget() {
    let source = "Public Function Run(ByVal Form As Object, ByVal Wait As Long) As Long\n\
        Dim I As Long, J As Long\n\
        For I = 1 To 10\n If Wait Then Form.NextInput Else Form.Other\n\
        For J = 1 To 50\n Run = Run + 1\n Next\n Next\nEnd Function";
    for backend in [Backend::Interpreter, Backend::Jit]
        .into_iter()
        .filter(|b| *b != Backend::Jit || cfg!(feature = "jit"))
    {
        let form = Rc::new(Form);
        // SAFETY: the form is retained as the identity owner for the service.
        let object = unsafe {
            api::HostObject::new_with_services(
                api::object::IDISPATCH,
                vec![],
                form.clone(),
                Rc::as_ptr(&form).cast(),
                form,
            )
        };
        let session = Module::load("Api", source)
            .unwrap()
            .into_session(backend)
            .unwrap();
        let run = session.bind("Api", "Run", ProcedureKind::Function).unwrap();
        let steps = |wait| {
            session.call_values(
                &run,
                &[
                    api::ValueSlot::Object(object.argument()),
                    api::ValueSlot::Long(wait),
                ],
                &mut api::TypedContext {
                    remaining_blocks: STEP,
                },
            )
        };
        assert!(
            matches!(steps(0), Err(Error::BudgetExceeded)),
            "{backend:?}"
        );
        assert!(
            matches!(steps(1), Ok(api::Value::Long(500))),
            "{backend:?}: {:?}",
            steps(1).err()
        );
    }
}

struct Control(Cell<i32>);
impl api::HostObjectServices for Control {
    fn invoke_dynamic(
        &self,
        call: &DynamicMemberCall,
        args: &mut [api::Variant],
        _: &mut api::TypedContext,
    ) -> Result<api::Variant, api::TypedFault> {
        assert_eq!(call.name.as_deref(), Some("Value"));
        match call.kind {
            K::Get => Ok(api::Variant::from_i32(self.0.get())),
            K::Let => {
                assert!(!call.arguments[0].by_ref);
                self.0.set(args[0].as_i32().unwrap());
                Ok(api::Variant::empty())
            }
            other => panic!("unexpected call kind {other:?}"),
        }
    }
}

#[test]
fn owning_call_by_name_uses_runtime_name_and_accessor() {
    let source = r#"
Public Function GetControl(ByVal target As Object, ByVal member As String, ByVal kind As Long) As Variant
    GetControl = VBA.CallByName(target, member, kind)
End Function
Public Sub SetControl(ByVal target As Object, ByVal member As String, ByVal kind As Long, ByVal number As Long)
    VBA.CallByName target, member, kind, number
End Sub
"#;
    for backend in [Backend::Interpreter, Backend::Jit]
        .into_iter()
        .filter(|backend| *backend != Backend::Jit || cfg!(feature = "jit"))
    {
        let session = Module::load("Accessors", source)
            .unwrap()
            .into_session(backend)
            .unwrap();
        let get = session
            .bind("Accessors", "GetControl", ProcedureKind::Function)
            .unwrap();
        let set = session
            .bind("Accessors", "SetControl", ProcedureKind::Sub)
            .unwrap();
        let control = Rc::new(Control(Cell::new(0)));
        // SAFETY: the control is retained as the identity owner for the service.
        let object = unsafe {
            api::HostObject::new_with_services(
                api::object::IDISPATCH,
                vec![],
                control.clone(),
                Rc::as_ptr(&control).cast(),
                control,
            )
        };
        let name = api::value::BStr::from("Value");
        let value = api::ValueSlot::Object(object.argument());
        let name = api::ValueSlot::String(&name);
        let mut ctx = api::TypedContext {
            remaining_blocks: 1000,
        };
        session
            .call_values(
                &set,
                &[
                    value,
                    name,
                    api::ValueSlot::Long(4),
                    api::ValueSlot::Long(17),
                ],
                &mut ctx,
            )
            .unwrap();
        let result = session
            .call_values(&get, &[value, name, api::ValueSlot::Long(2)], &mut ctx)
            .unwrap();
        assert!(matches!(result, api::Value::Variant(v) if v.as_i32() == Some(17)));
        assert!(matches!(
            session.call_values(&get, &[value, name, api::ValueSlot::Long(3)], &mut ctx),
            Err(Error::Runtime { number: 438, .. })
        ));
    }
}
