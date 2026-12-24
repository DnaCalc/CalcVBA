//! A default member that takes no arguments passes them on to the default member of what it
//! returns, as `Me("TextBox1")` and `Me!TextBox1` reach `Me.Controls.Item("TextBox1")`.

use calcvba_differential::{Canon, Executor, run_manifest, run_project_closure};
use calcvba_symbol::manifest as sym;

const FORM: &str = "Private held As New Bag\n\
Public Property Get Controls() As Bag\n\
Attribute Controls.VB_UserMemId = 0\n    Set Controls = held\n\
End Property\n\
Public Function Inside() As String\n\
    Me!A.Text = \"a\"\n    Me(\"B\").Text = \"b\"\n\
    Inside = Me(\"A\").Text & Me!B.Text\n\
End Function\n";
const BAG: &str = "Private names As New Collection\n\
Public Property Get Item(ByVal key As Variant) As Object\n\
Attribute Item.VB_UserMemId = 0\n\
    Dim one As Box\n\
    For Each one In names\n\
        If one.Key = key Then Set Item = one: Exit Property\n\
    Next\n\
    Set one = New Box\n    one.Key = key\n    names.Add one\n    Set Item = one\n\
End Property\n\
Public Property Get Count() As Long\n    Count = names.Count\nEnd Property\n";
const BOX: &str = "Public Key As String\n\
Private held As Variant\n\
Public Property Get Text() As Variant\n\
Attribute Text.VB_UserMemId = 0\n    Text = held\n\
End Property\n\
Public Property Let Text(ByVal v As Variant)\n    held = v\nEnd Property\n";

fn module(name: &str, kind: sym::ModuleKind, source: &str) -> sym::ModuleUnit {
    let mut attributes = sym::ModuleAttributes::named(name);
    attributes.vb_predeclared_id = name == "Form";
    attributes.vb_exposed = true;
    attributes.vb_creatable = true;
    sym::ModuleUnit {
        module_name: name.into(),
        module_kind: kind,
        attributes,
        source: source.into(),
    }
}

fn project(name: &str, modules: Vec<sym::ModuleUnit>) -> sym::SymbolProjectManifest {
    sym::SymbolProjectManifest {
        project_name: name.into(),
        project_kind: sym::ProjectKind::Source,
        modules,
        references: Vec::new(),
        reference_projects: Vec::new(),
        conditional_constants: Default::default(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    }
}

/// `r` after `Main`. The two classes behind the form are in the same project or in one it refers to.
fn run(executor: Executor, main: &str, library: bool) -> String {
    let behind = vec![
        module("Bag", sym::ModuleKind::Class, BAG),
        module("Box", sym::ModuleKind::Class, BOX),
    ];
    let mut app = project(
        "App",
        vec![
            module("Main", sym::ModuleKind::Procedural, main),
            module("Form", sym::ModuleKind::Class, FORM),
        ],
    );
    let outcome = if library {
        app.references = vec![sym::ProjectReference::Project {
            referenced_project_name: "Lib".into(),
        }];
        app.reference_projects = vec![sym::ReferencedProjectManifest {
            conditional_constants: Default::default(),
            project_name: "Lib".into(),
            conditional_compilation_target: None,
            project_kind: sym::ProjectKind::Library,
            modules: behind.clone(),
        }];
        let mut lib = project("Lib", behind);
        lib.project_kind = sym::ProjectKind::Library;
        run_project_closure(executor, &[lib, app])
    } else {
        app.modules.extend(behind);
        run_manifest(executor, &app)
    };
    match outcome.result {
        _ if outcome.unsupported.is_some() => format!("declined: {:?}", outcome.unsupported),
        Ok(values) => match values.first() {
            Some(Canon::Str(text)) => text.clone(),
            other => format!("{other:?}"),
        },
        Err(why) => why.lines().next().unwrap_or_default().into(),
    }
}

const CASES: &[(&str, &str, &str)] = &[
    ("inside", "r = f.Inside()", "ab"),
    ("bang", "f!A.Text = 1\nr = f!A.Text & f!A", "11"),
    ("bang let", "f!A = 2\nr = f!A.Text", "2"),
    (
        "index",
        // CStr: `&` has rules of its own for a class object in a Variant (object_operators_excel).
        "f(\"A\").Text = 3\nr = f(\"A\").Text & CStr(f(\"A\"))",
        "33",
    ),
    ("index let", "f(\"A\") = 4\nr = f(\"A\").Text", "4"),
    (
        "computed",
        "For i = 1 To 3\nf(\"T\" & i).Text = i\nNext\nr = f(\"T2\").Text & f.Controls.Count",
        "23",
    ),
    (
        "with",
        "With f(\"A\")\n.Text = 6\nr = .Text\nEnd With\nWith f\n!B = 7\nr = r & !B.Text\nEnd With",
        "67",
    ),
    (
        "set",
        "Dim b As Object\nSet b = f(\"A\")\nb.Text = 8\nSet b = f!A\nr = b.Text & TypeName(f(\"A\"))",
        "8Box",
    ),
    (
        "name",
        "Form!A = 1\nForm(\"B\").Text = 2\nForm(\"C\") = 3\nr = Form!A.Text & Form(\"B\") & Form(\"C\").Text",
        "123",
    ),
    (
        "argument",
        "f!A = 9\nr = Shown(f(\"A\")) & Shown(f!A)",
        "99",
    ),
    (
        "result",
        "Made()(\"A\").Text = 5\nMade()!B = 6\nr = Made()(\"A\").Text & Made()!B",
        "56",
    ),
];

#[test]
fn arguments_go_on_to_the_default_member_of_what_a_plain_one_returns() {
    let mut wrong = Vec::new();
    for executor in [Executor::Vm3, Executor::Jit] {
        for dim in ["Form", "Object", "Variant"] {
            for (what, code, expected) in CASES {
                let main = format!(
                    "Public r As Variant\nPrivate made_ As Object\n\
Private Function Shown(ByVal v As Variant) As String\n    Shown = v\nEnd Function\n\
Private Function Made() As {dim}\n    If made_ Is Nothing Then Set made_ = New Form\n    Set Made = made_\nEnd Function\n\
Public Sub Main()\nDim f As {dim}, i As Long\nSet f = New Form\n{code}\nr = CStr(r)\nEnd Sub\n"
                );
                for library in [false, true] {
                    let got = run(executor, &main, library);
                    if got != *expected {
                        wrong.push(format!(
                            "{executor:?} As {dim}, library {library}, {what}: {got}"
                        ));
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Excel meets a control of MSForms as a COM object, also in a Variant, so an operator reads its
/// default member; over a VBA class in a Variant VBE7 drops the operation (object_operators_excel).
#[test]
fn operators_read_an_object_of_a_com_library_written_in_vba() {
    let main = "Public r As Variant\n\
Public Sub Main()\nDim b As New Box, v As Variant, t As String\nb.Text = 4\nSet v = b\nt = \"x\"\n\
r = t & v & \"|\" & (v & t) & \"|\" & (v + 1) & \"|\" & (1 + v) & \"|\" & (v * v)\nEnd Sub\n";
    for executor in [Executor::Vm3, Executor::Jit] {
        for (com_class, expected) in [(true, "x4|4x|5|5|16"), (false, "4|4|4|4|4")] {
            let mut class = module("Box", sym::ModuleKind::Class, BOX);
            class.attributes.com_class = com_class;
            let app = project(
                "App",
                vec![module("Main", sym::ModuleKind::Procedural, main), class],
            );
            let outcome = run_manifest(executor, &app);
            let got = match outcome.result.as_ref().map(|values| values.first()) {
                Ok(Some(Canon::Str(text))) => text.clone(),
                _ => format!("{:?} {:?}", outcome.result, outcome.unsupported),
            };
            assert_eq!(got, expected, "{executor:?}, com_class {com_class}");
        }
    }
}
