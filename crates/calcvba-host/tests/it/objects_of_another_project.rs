//! An instance that one project hands to another (`Application.Run`): the other project's calls of
//! it run where it was made.
use calcvba_host::{Backend, Module, OwnedSession};
use calcvba_host_api::object::{
    DynamicMemberCall, DynamicMemberKind, HostEnumerator, HostObject, HostObjectServices, IDISPATCH,
};
use calcvba_host_api::{TypedContext, TypedFault, Value};
use calcvba_runtime::{ObjectRef, ObjectRefExt, Variant, stand_in};
use calcvba_symbol::manifest as sym;
use std::cell::RefCell;
use std::rc::Rc;

on_each_engine! {
    calls_run_in_the_project_of_the_instance
    an_instance_is_no_class_of_the_other_project
}

const MAKER: &str = r#"
Private Made As Long
Public Function Make(ByVal Name As String) As Object
    Dim T As New Thing
    T.Name = Name
    Made = Made + 1
    Set Make = T
End Function
Public Function MakeTwo() As Collection
    Set MakeTwo = New Collection
    MakeTwo.Add Make("one"), "a"
    MakeTwo.Add Make("two"), "b"
End Function
Public Function Tell(ByVal Text As String) As String
    Tell = Text & " of " & Made
End Function
Public Function HelpCall(ByVal Target As Object, ByVal Name As String, ByVal Kind As Long, ByVal Count As Long, A As Variant, B As Variant) As Variant
    Dim Answer As Variant
    Select Case Count
    Case 0: Answer = Array(CallByName(Target, Name, Kind))
    Case 1: Answer = Array(CallByName(Target, Name, Kind, A))
    Case 2: Answer = Array(CallByName(Target, Name, Kind, A, B))
    End Select
    HelpCall = Array(Answer(0), A, B)
End Function
Public Function HelpDefault(ByVal Target As Object) As Variant
    HelpDefault = Array(Target, Target.Value)
    Dim V As Variant
    V = Target
    HelpDefault = V
End Function
Public Function HelpItems(ByVal Target As Object) As Collection
    Dim Item As Variant
    Set HelpItems = New Collection
    For Each Item In Target
        HelpItems.Add Item
    Next Item
End Function
"#;

const THING: &str = r#"
Public Name As String
Private Parts As New Collection
Private Sub Class_Initialize()
    Parts.Add 10
    Parts.Add 20
End Sub
Public Function Describe() As String
    Describe = Tell(Name)
End Function
Public Sub Double(N As Variant)
    N = N * 2
End Sub
Public Property Get Value() As Variant
Attribute Value.VB_UserMemId = 0
    Value = "I am " & Name
End Property
Public Property Get Sum(ByVal A As Long, ByVal B As Long) As Long
    Sum = A + B
End Property
Public Sub Fail()
    Err.Raise 1234, , "no such luck"
End Sub
Public Property Get All() As IUnknown
Attribute All.VB_UserMemId = -4
    Set All = Parts.[_NewEnum]
End Property
"#;

const USER: &str = r#"
Private Made As Long
Private Kept As Object
Public Function Keep(ByVal O As Object) As String
    Set Kept = O
    Keep = TypeName(Kept) & " " & (Kept Is O) & " " & Kept.Name & ", " & O.Describe
End Function
Public Function Change(ByVal O As Object) As String
    O.Name = "new"
    Dim N As Variant
    N = 21
    O.Double N
    Change = Kept.Name & " " & N & " " & O.Sum(1, 2) & " " & CallByName(O, "Describe", vbMethod)
End Function
Public Function DefaultOf(ByVal O As Variant) As String
    DefaultOf = "" & O & "."
End Function
Public Function Items(ByVal O As Object) As String
    Dim I As Variant
    For Each I In O
        Items = Items & I & ";"
    Next I
End Function
Public Function Failing(ByVal O As Object) As String
    On Error Resume Next
    O.Fail
    Failing = Err.Number & " " & Err.Description
End Function
Public Function OfList(ByVal C As Collection) As String
    Dim T As Object
    For Each T In C
        OfList = OfList & T.Name & ";"
    Next T
    OfList = OfList & C("b").Describe
End Function
Public Function AsThing(ByVal O As Object) As String
    Dim T As Thing
    AsThing = (TypeOf O Is Thing) & " " & (TypeOf O Is Object)
    On Error Resume Next
    Set T = O
    AsThing = AsThing & " " & Err.Number
End Function
"#;

thread_local! {
    static MAKER_SESSION: RefCell<Option<Rc<OwnedSession>>> = const { RefCell::new(None) };
}

fn call(session: &OwnedSession, name: &str, args: &[Variant]) -> Result<Variant, TypedFault> {
    let procedure = session
        .procedures()
        .find(|p| p.name == name)
        .unwrap()
        .clone();
    let bound = session.bind_procedure(&procedure).unwrap();
    session
        .call_bound(&bound, args, 1_000_000)
        .map_err(|error| match error {
            calcvba_host::Error::Runtime {
                number,
                description,
                ..
            } => TypedFault {
                number,
                description,
                source: None,
                help_file: None,
                help_context: None,
            },
            other => panic!("{name}: {other:?}"),
        })
}

fn helped(name: &str, args: &[Variant]) -> Result<Variant, TypedFault> {
    let maker = MAKER_SESSION.with_borrow(|maker| maker.clone().unwrap());
    call(&maker, name, args)
}

struct Answers(Variant);

impl HostObjectServices for Answers {
    fn type_name(&self) -> Option<String> {
        Some(self.0.as_object_ref()?.class_descriptor().name.to_string())
    }
    fn default_value(&self, _: &mut TypedContext) -> Option<Result<Variant, TypedFault>> {
        Some(helped("HelpDefault", std::slice::from_ref(&self.0)))
    }
    fn invoke_dynamic(
        &self,
        call: &DynamicMemberCall,
        arguments: &mut [Variant],
        _: &mut TypedContext,
    ) -> Result<Variant, TypedFault> {
        let Some(name) = &call.name else {
            return helped("HelpDefault", std::slice::from_ref(&self.0));
        };
        let kind = match call.kind {
            DynamicMemberKind::Method => 1,
            DynamicMemberKind::Get => 2,
            DynamicMemberKind::Let => 4,
            DynamicMemberKind::Set => 8,
        };
        let mut args = vec![
            self.0.clone(),
            Variant::from_string(name.as_str()),
            Variant::from_i32(kind),
            Variant::from_i32(arguments.len() as i32),
        ];
        args.extend((0..2).map(|at| arguments.get(at).cloned().unwrap_or_else(Variant::empty)));
        let answer = helped("HelpCall", &args)?;
        let mut parts = answer
            .as_safearray()
            .unwrap()
            .enumeration_elements()
            .unwrap();
        for (argument, now) in arguments.iter_mut().zip(parts.drain(1..)) {
            *argument = now;
        }
        Ok(parts.remove(0))
    }
    fn enumerator(&self, _: &mut TypedContext) -> Result<HostEnumerator, i32> {
        let items = helped("HelpItems", std::slice::from_ref(&self.0)).map_err(|f| f.number)?;
        let items = items.as_object_ref().unwrap().native_collection_snapshot();
        let mut items = items.unwrap().into_iter();
        Ok(HostEnumerator::new(move |_| {
            Ok(items.next().map(Value::Variant))
        }))
    }
}

fn answers(object: &ObjectRef) -> Option<ObjectRef> {
    let services = Rc::new(Answers(Variant::from_object_ref(object.clone())));
    let identity = Rc::as_ptr(&services).cast();
    // SAFETY: the object keeps the services, whose address is its identity, and gives no views.
    let host = unsafe {
        HostObject::new_with_services(IDISPATCH, vec![], services.clone(), identity, services)
    };
    Some(host.object_ref())
}

fn load(main: &str, classes: &[(&str, &str)], backend: Backend) -> Rc<OwnedSession> {
    let module = |name: &str, kind, source: &str| sym::ModuleUnit {
        module_name: name.into(),
        module_kind: kind,
        attributes: sym::ModuleAttributes::named(name),
        source: source.into(),
    };
    let mut modules = vec![module("Main", sym::ModuleKind::Procedural, main)];
    modules.extend(
        classes
            .iter()
            .map(|(name, source)| module(name, sym::ModuleKind::Class, source)),
    );
    let manifest = sym::SymbolProjectManifest {
        project_name: "Project".into(),
        project_kind: sym::ProjectKind::Source,
        modules,
        references: vec![],
        reference_projects: vec![],
        conditional_constants: Default::default(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    };
    let module = Module::load_project(&manifest, &calcvba_symbol::CatalogTypeLibResolver).unwrap();
    Rc::new(module.into_session(backend).unwrap())
}

/// The session of the project that uses instances of the other one. When it goes, nothing answers for them any more: as
/// WebAssembly every test runs on the same thread.
struct User(Rc<OwnedSession>);

impl std::ops::Deref for User {
    type Target = OwnedSession;
    fn deref(&self) -> &OwnedSession {
        &self.0
    }
}

impl Drop for User {
    fn drop(&mut self) {
        stand_in::set_stand_ins(None);
        MAKER_SESSION.set(None);
    }
}

fn both(backend: Backend) -> User {
    stand_in::set_stand_ins(Some(answers));
    let maker = load(MAKER, &[("Thing", THING)], backend);
    MAKER_SESSION.set(Some(maker));
    // The other project has classes too, in another order.
    let other = "Public Name As String\n";
    User(load(USER, &[("Other", other), ("Thing", other)], backend))
}

fn text(session: &OwnedSession, name: &str, args: &[Variant]) -> String {
    match call(session, name, args) {
        Ok(value) => value.as_bstr().unwrap().to_string(),
        Err(fault) => format!("{} {}", fault.number, fault.description),
    }
}

fn calls_run_in_the_project_of_the_instance(backend: Backend) {
    let user = both(backend);
    let made = [helped("Make", &[Variant::from_string("first")]).unwrap()];
    assert_eq!(text(&user, "Keep", &made), "Thing True first, first of 1");
    assert_eq!(text(&user, "Change", &made), "new 42 3 new of 1");
    assert_eq!(text(&user, "DefaultOf", &made), "I am new.");
    assert_eq!(text(&user, "Items", &made), "10;20;");
    assert_eq!(text(&user, "Failing", &made), "1234 no such luck");
    let two = [helped("MakeTwo", &[]).unwrap()];
    assert_eq!(text(&user, "OfList", &two), "one;two;two of 3");
}

fn an_instance_is_no_class_of_the_other_project(backend: Backend) {
    let user = both(backend);
    let made = [helped("Make", &[Variant::from_string("first")]).unwrap()];
    assert_eq!(text(&user, "AsThing", &made), "False True 13");
}
