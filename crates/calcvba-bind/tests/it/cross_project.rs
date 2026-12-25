//! End-to-end cross-VBA-project references: real source for *several* projects →
//! `calcvba_bind::bind_projects` (one program per project) → `calcvba_ir::elaborate`
//! → `calcvba_vm3::Vm3::link` (the ".NET assembly" model) → run. Exercises every
//! cross-bundle binding form: a hidden-module function call, `New` + method on a
//! referenced coclass, a referenced `Const`/`Enum` value, cross-bundle `WithEvents`,
//! `TypeOf … Is` a referenced interface, and multi-level / diamond reference chains.

use std::collections::BTreeMap;

use calcvba_bind::bind_projects;
use calcvba_bundle::coreir::{CoreArg, CoreCallee, CoreConst, CoreStmt, CoreValue};
use calcvba_hal::HostPolicy;
use calcvba_hal::adapters::null::NullHostServices;
use calcvba_symbol::manifest::{
    ModuleAttributes, ModuleKind, ModuleUnit, ProjectKind, ProjectReference,
    ReferencedProjectManifest, SymbolProjectManifest,
};
use calcvba_symbol::provider::TypeLibResolver;

struct NullTypeLibs;
impl TypeLibResolver for NullTypeLibs {
    fn resolve(
        &self,
        _request: &calcvba_com::TypeLibResolveRequest,
    ) -> Option<calcvba_com::TypeLibMetadataBlob> {
        None
    }
}

// ── Fixture builders ─────────────────────────────────────────────────────────

fn proc_module(name: &str, src: &str) -> ModuleUnit {
    ModuleUnit {
        module_name: name.into(),
        module_kind: ModuleKind::Procedural,
        attributes: ModuleAttributes::named(name),
        source: src.into(),
    }
}

fn class_module(name: &str, src: &str, creatable: bool) -> ModuleUnit {
    let mut attrs = ModuleAttributes::named(name);
    attrs.vb_exposed = true;
    attrs.vb_creatable = creatable;
    ModuleUnit {
        module_name: name.into(),
        module_kind: ModuleKind::Class,
        attributes: attrs,
        source: src.into(),
    }
}

/// A `VB_PredeclaredId = True` class module — its name denotes a global singleton
/// instance (the `ThisWorkbook`/`Sheet1` document-module shape). Exposed so a
/// referencing project can reach it cross-bundle.
fn predeclared_class_module(name: &str, src: &str) -> ModuleUnit {
    let mut m = class_module(name, src, false);
    m.attributes.vb_predeclared_id = true;
    m
}

fn referenced(project_name: &str, modules: Vec<ModuleUnit>) -> ReferencedProjectManifest {
    ReferencedProjectManifest {
        conditional_constants: Default::default(),
        project_name: project_name.into(),
        conditional_compilation_target: None,
        project_kind: ProjectKind::Library,
        modules,
    }
}

fn project(
    name: &str,
    modules: Vec<ModuleUnit>,
    refs: Vec<ReferencedProjectManifest>,
) -> SymbolProjectManifest {
    let references = refs
        .iter()
        .map(|r| ProjectReference::Project {
            referenced_project_name: r.project_name.clone(),
        })
        .collect();
    SymbolProjectManifest {
        project_name: name.into(),
        project_kind: ProjectKind::Source,
        modules,
        references,
        reference_projects: refs,
        conditional_constants: BTreeMap::new(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    }
}

/// Bind the whole closure (leaf-first, entry last), elaborate each project to OxIR,
/// link them on vm3 (entry last), run, and return the entry program's global 0.
fn link_run_global0_i32(closure_leaf_first: &[SymbolProjectManifest]) -> Option<i32> {
    let programs = bind_projects(closure_leaf_first, &NullTypeLibs).expect("bind_projects");
    let oxps: Vec<_> = programs
        .iter()
        .map(|p| calcvba_ir::elaborate::elaborate(p).expect("elaborate"))
        .collect();
    let refs: Vec<&_> = oxps.iter().collect();
    let host = NullHostServices::new(HostPolicy::default());
    let mut vm = calcvba_vm3::Vm3::link(&refs, &host).expect("link");
    vm.run_entry().expect("run");
    vm.slot(0).and_then(|v| v.as_i32())
}

fn link_run_fails(closure_leaf_first: &[SymbolProjectManifest]) {
    let programs = bind_projects(closure_leaf_first, &NullTypeLibs).expect("bind_projects");
    let oxps: Vec<_> = programs
        .iter()
        .map(|p| calcvba_ir::elaborate::elaborate(p).expect("elaborate"))
        .collect();
    let refs: Vec<&_> = oxps.iter().collect();
    let host = NullHostServices::new(HostPolicy::default());
    let mut vm = calcvba_vm3::Vm3::link(&refs, &host).expect("link");
    assert!(vm.run_entry().is_err());
}

fn bind_projects_error(closure_leaf_first: &[SymbolProjectManifest]) -> String {
    format!(
        "{:?}",
        bind_projects(closure_leaf_first, &NullTypeLibs).expect_err("bind_projects should fail")
    )
}

fn core_arg_const(arg: &CoreArg) -> Option<&CoreConst> {
    match arg {
        CoreArg::ByVal(value) => core_value_const(value),
        _ => None,
    }
}

fn core_value_const(value: &CoreValue) -> Option<&CoreConst> {
    match value {
        CoreValue::Const(c) => Some(c),
        CoreValue::Coerce { value, .. } => core_value_const(value),
        _ => None,
    }
}

// ── The Lib + App two-project fixture ────────────────────────────────────────

/// A reusable `Lib` project: a hidden-module function + a `Const`/`Enum`, a
/// creatable `Widget` with a method, an event source `Clock`, an interface `IShape`
/// and an implementer `Circle`.
fn lib_modules() -> Vec<ModuleUnit> {
    vec![
        proc_module(
            "LibMod",
            "Public Function Add(ByVal a As Long, ByVal b As Long) As Long\n\
             Add = a + b\n\
             End Function\n\
             Public Const KMax As Long = 10\n\
             Public Enum Color\n  Red = 1\n  Green\nEnd Enum\n",
        ),
        class_module(
            "Widget",
            "Public Function Doubled(ByVal n As Long) As Long\nDoubled = n * 2\nEnd Function\n",
            true,
        ),
        class_module(
            "Clock",
            "Public Event Tick(ByVal n As Long)\n\
             Public Sub Fire()\nRaiseEvent Tick(7)\nEnd Sub\n",
            true,
        ),
        class_module("IShape", "Public Sub Draw()\nEnd Sub\n", false),
        class_module(
            "Circle",
            "Implements IShape\nPrivate Sub IShape_Draw()\nEnd Sub\n",
            true,
        ),
    ]
}

#[test]
fn cross_project_call_const_enum_new_method_and_typeof() {
    // App references Lib and exercises: a hidden-module function call, a referenced
    // `Const` and `Enum` value, `New` + a method on a referenced coclass, and
    // `TypeOf … Is` a referenced interface — accumulating one bit per check.
    let lib = project("Lib", lib_modules(), vec![]);
    let app = project(
        "App",
        vec![proc_module(
            "Main",
            "Public r As Long\n\
             Sub Main()\n\
             \x20   r = 0\n\
             \x20   If Add(2, 3) = 5 Then r = r + 1\n\
             \x20   If KMax = 10 Then r = r + 2\n\
             \x20   If Green = 2 Then r = r + 4\n\
             \x20   Dim w As Widget\n\
             \x20   Set w = New Lib.Widget\n\
             \x20   If w.Doubled(21) = 42 Then r = r + 8\n\
             \x20   Dim s As Object\n\
             \x20   Set s = New Lib.Circle\n\
             \x20   If TypeOf s Is Lib.IShape Then r = r + 16\n\
             End Sub\n",
        )],
        vec![referenced("Lib", lib_modules())],
    );
    assert_eq!(link_run_global0_i32(&[lib, app]), Some(1 + 2 + 4 + 8 + 16));
}

#[test]
fn a_class_is_one_type_with_and_without_its_projects_name() {
    let lib = project("Lib", lib_modules(), vec![]);
    let app = project(
        "App",
        vec![
            class_module("Own", "Public N As Long\n", false),
            proc_module(
                "Main",
                "Public r As Long\n\
                 Sub Main()\n\
                 \x20   Dim a As Lib.Widget, b As Widget, c As App.Own\n\
                 \x20   Set a = New Lib.Widget: Set b = a: Set c = New Own\n\
                 \x20   Bare a: Full b: Mine c\n\
                 End Sub\n\
                 Sub Bare(w As Widget)\n r = r + w.Doubled(1)\nEnd Sub\n\
                 Sub Full(w As Lib.Widget)\n r = r + w.Doubled(2)\nEnd Sub\n\
                 Sub Mine(o As Own)\n o.N = 8: r = r + o.N\nEnd Sub\n",
            ),
        ],
        vec![referenced("Lib", lib_modules())],
    );
    assert_eq!(link_run_global0_i32(&[lib, app]), Some(2 + 4 + 8));
}

#[test]
fn cross_module_enum_member_consts_execute() {
    let app = project(
        "App",
        vec![
            proc_module(
                "Types",
                "Public Enum EncodingMode\nStrictUrlEncoding = 0\nFormUrlEncoding = 1\nEnd Enum\n",
            ),
            proc_module(
                "Main",
                "Public r As Long\n\
                 Public Const FromBare As Long = FormUrlEncoding + 1\n\
                 Public Const FromQualified As Long = EncodingMode.FormUrlEncoding + 2\n\
                 Public Const FromModuleMember As Long = Types.FormUrlEncoding + 3\n\
                 Public Const FromProjectQualified As Long = App.EncodingMode.FormUrlEncoding + 4\n\
                 Sub Main()\n\
                 \x20   r = FromBare + FromQualified + FromModuleMember + FromProjectQualified\n\
                 End Sub\n",
            ),
        ],
        vec![],
    );
    assert_eq!(link_run_global0_i32(&[app]), Some(2 + 3 + 4 + 5));
}

#[test]
fn referenced_project_enum_member_consts_execute() {
    let lib = project("Lib", lib_modules(), vec![]);
    let app = project(
        "App",
        vec![proc_module(
            "Main",
            "Public r As Long\n\
             Public Const FromPlainConst As Long = KMax + 1\n\
             Public Const FromBare As Long = Green + 2\n\
             Public Const FromQualified As Long = Color.Green + 3\n\
             Public Const FromProjectQualified As Long = Lib.Color.Green + 4\n\
             Sub Main()\n\
             \x20   r = FromPlainConst + FromBare + FromQualified + FromProjectQualified\n\
             End Sub\n",
        )],
        vec![referenced("Lib", lib_modules())],
    );
    assert_eq!(link_run_global0_i32(&[lib, app]), Some(11 + 4 + 5 + 6));
}

#[test]
fn cross_project_withevents() {
    // A sink class in App holds `WithEvents src As Lib.Clock`; firing the source's
    // event (in Lib's bundle) must route to the sink's handler (in App's bundle).
    let app = project(
        "App",
        vec![
            proc_module(
                "Main",
                "Public r As Long\n\
                 Sub Main()\n\
                 \x20   Dim L As Listener\n\
                 \x20   Set L = New Listener\n\
                 \x20   L.Hook\n\
                 \x20   L.Go\n\
                 \x20   r = L.Fired\n\
                 End Sub\n",
            ),
            class_module(
                "Listener",
                "Private WithEvents src As Lib.Clock\n\
                 Public Fired As Long\n\
                 Public Sub Hook()\nSet src = New Lib.Clock\nEnd Sub\n\
                 Public Sub Go()\nsrc.Fire\nEnd Sub\n\
                 Private Sub src_Tick(ByVal n As Long)\nFired = n\nEnd Sub\n",
                true,
            ),
        ],
        vec![referenced("Lib", lib_modules())],
    );
    // The event carried 7 from Lib's `RaiseEvent Tick(7)` into App's `src_Tick`.
    let lib = project("Lib", lib_modules(), vec![]);
    assert_eq!(link_run_global0_i32(&[lib, app]), Some(7));
}

#[test]
fn cross_bundle_call_arg_reads_callers_global() {
    // A cross-bundle call argument that is one of the *caller's* module globals must
    // be resolved against the caller's bundle, BEFORE dispatch switches to the
    // callee's bundle (bare global slots resolve against the current bundle). `seed`
    // is App global 1; if it were read after the bundle switch it would resolve to
    // Lib's globals (wrong / out of range).
    let lib = project(
        "Lib",
        vec![proc_module(
            "LibMod",
            "Public Function Echo(ByVal n As Long) As Long\nEcho = n\nEnd Function\n",
        )],
        vec![],
    );
    let app = project(
        "App",
        vec![proc_module(
            "Main",
            "Public r As Long\n\
             Public seed As Long\n\
             Sub Main()\n\
             \x20   seed = 41\n\
             \x20   r = Echo(seed) + 1\n\
             End Sub\n",
        )],
        vec![referenced(
            "Lib",
            vec![proc_module(
                "LibMod",
                "Public Function Echo(ByVal n As Long) As Long\nEcho = n\nEnd Function\n",
            )],
        )],
    );
    // r (App global 0) = Echo(seed=41) + 1 = 42.
    assert_eq!(link_run_global0_i32(&[lib, app]), Some(42));
}

#[test]
fn cross_bundle_free_function_reorders_named_args() {
    // Out-of-order named args to a referenced hidden-module function must land in
    // their declared positional slots (the cross-bundle callee is positional).
    let lib_mod = || {
        proc_module(
            "LibMod",
            "Public Function Diff(ByVal a As Long, ByVal b As Long) As Long\nDiff = a - b\nEnd Function\n",
        )
    };
    let lib = project("Lib", vec![lib_mod()], vec![]);
    let app = project(
        "App",
        vec![proc_module(
            "Main",
            "Public r As Long\nSub Main()\nr = Diff(b:=3, a:=10)\nEnd Sub\n",
        )],
        vec![referenced("Lib", vec![lib_mod()])],
    );
    // a - b = 10 - 3 = 7 (NOT source order 3 - 10 = -7).
    assert_eq!(link_run_global0_i32(&[lib, app]), Some(7));
}

#[test]
fn cross_bundle_free_function_rejects_duplicate_named_arg_mapping() {
    // smc7: Excel reports `Named argument already specified` for both argument lists on a
    // procedure of a VBA project; the referenced project gives the same diagnostic.
    let lib_mod = || {
        proc_module(
            "LibMod",
            "Public Function Diff(ByVal a As Long, ByVal b As Long) As Long\nDiff = a - b\nEnd Function\n",
        )
    };
    let lib_class = || {
        class_module(
            "Calc",
            "Public Function Diff(ByVal a As Long, ByVal b As Long) As Long\nDiff = a - b\nEnd Function\n",
            true,
        )
    };
    for call in [
        "r = Diff(1, a:=2)",
        "r = Diff(a:=1, a:=2)",
        "Dim c As New Calc\nr = c.Diff(1, a:=2)",
        "Dim c As New Calc\nr = c.Diff(a:=1, a:=2)",
    ] {
        let lib = project("Lib", vec![lib_mod(), lib_class()], vec![]);
        let app = project(
            "App",
            vec![proc_module(
                "Main",
                &format!("Public r As Long\nSub Main()\n{call}\nEnd Sub\n"),
            )],
            vec![referenced("Lib", vec![lib_mod(), lib_class()])],
        );
        let err = bind_projects_error(&[lib, app]);
        assert!(
            err.contains("NamedArgumentAlreadySpecified"),
            "{call}: unexpected error: {err}"
        );
    }
}

#[test]
fn cross_bundle_free_function_rejects_positional_after_named_arg() {
    let lib_mod = || {
        proc_module(
            "LibMod",
            "Public Function Diff(ByVal a As Long, ByVal b As Long) As Long\nDiff = a - b\nEnd Function\n",
        )
    };
    let lib = project("Lib", vec![lib_mod()], vec![]);
    let app = project(
        "App",
        vec![proc_module(
            "Main",
            "Public r As Long\nSub Main()\nr = Diff(b:=2, 1)\nEnd Sub\n",
        )],
        vec![referenced("Lib", vec![lib_mod()])],
    );
    let err = bind_projects_error(&[lib, app]);
    assert!(
        err.contains("positional argument cannot follow named argument"),
        "unexpected error: {err}"
    );
}

#[test]
fn cross_bundle_free_function_applies_optional_defaults() {
    let lib_mod = || {
        proc_module(
            "LibMod",
            "Public Function Pack(ByVal text As String, Optional SpaceAsPlus As Boolean = False, Optional EncodeUnsafe As Boolean = True, Optional mode As Long = 7) As Long\n\
             If text = \"\" Then text = \"x\"\n\
             Pack = Len(text)\n\
             If SpaceAsPlus Then Pack = Pack + 10\n\
             If EncodeUnsafe Then Pack = Pack + 20\n\
             Pack = Pack + mode * 100\n\
             End Function\n\
             Public Function TypedDefaults(Optional label As String, Optional enabled As Boolean, Optional count As Long) As Long\n\
             TypedDefaults = Len(label)\n\
             If enabled Then TypedDefaults = TypedDefaults + 10\n\
             TypedDefaults = TypedDefaults + count * 100\n\
             End Function\n",
        )
    };
    let lib = project("Lib", vec![lib_mod()], vec![]);
    let app = project(
        "App",
        vec![proc_module(
            "Main",
            "Public r As Long\n\
             Sub Main()\n\
             r = Pack(\"abc\") + TypedDefaults()\n\
             End Sub\n",
        )],
        vec![referenced("Lib", vec![lib_mod()])],
    );
    // Pack: Len=3, SpaceAsPlus=False, EncodeUnsafe=True, mode=7 -> 723.
    // TypedDefaults: string/boolean/long declared defaults -> "", False, 0 -> 0.
    assert_eq!(link_run_global0_i32(&[lib, app]), Some(723));
}

#[test]
fn cross_bundle_variant_optional_default_preserves_integer_carrier() {
    let lib_mod = || {
        proc_module(
            "LibMod",
            "Public Function DefaultTag(Optional ByVal value As Variant = 7) As Long\n\
             DefaultTag = VarType(value)\n\
             End Function\n",
        )
    };
    let lib = project("Lib", vec![lib_mod()], vec![]);
    let app = project(
        "App",
        vec![proc_module(
            "Main",
            "Public r As Long\n\
             Sub Main()\n\
             r = DefaultTag()\n\
             End Sub\n",
        )],
        vec![referenced("Lib", vec![lib_mod()])],
    );
    assert_eq!(link_run_global0_i32(&[lib, app]), Some(2));
}

#[test]
fn active_optional_default_folds_referenced_project_const() {
    let lib_mod = || proc_module("LibMod", "Public Const DefaultMode As Long = 4\n");
    let lib = project("Lib", vec![lib_mod()], vec![]);
    let app = project(
        "App",
        vec![proc_module(
            "Main",
            "Public r As Long\n\
             Public Function LocalMode(Optional ByVal mode As Long = DefaultMode) As Long\n\
             LocalMode = mode\n\
             End Function\n\
             Sub Main()\n\
             r = LocalMode()\n\
             End Sub\n",
        )],
        vec![referenced("Lib", vec![lib_mod()])],
    );
    assert_eq!(link_run_global0_i32(&[lib, app]), Some(4));
}

#[test]
fn cross_bundle_method_publishes_const_expression_optional_default() {
    let lib_mod = || {
        proc_module(
            "LibMod",
            "Public Const DefaultMode As Long = 4\n\
             Public Function ModeValue(Optional ByVal mode As Long = DefaultMode + 1) As Long\n\
             ModeValue = mode\n\
             End Function\n",
        )
    };
    let lib = project("Lib", vec![lib_mod()], vec![]);
    let app = project(
        "App",
        vec![proc_module(
            "Main",
            "Public r As Long\n\
             Sub Main()\n\
             r = ModeValue()\n\
             End Sub\n",
        )],
        vec![referenced("Lib", vec![lib_mod()])],
    );
    assert_eq!(link_run_global0_i32(&[lib, app]), Some(5));
}

#[test]
fn cross_bundle_property_get_publishes_const_expression_optional_default() {
    let lib_mod = || {
        proc_module(
            "LibMod",
            "Public Const DefaultIndex As Long = 4\n\
             Public Property Get Item(Optional ByVal index As Long = DefaultIndex + 1) As Long\n\
             Item = index\n\
             End Property\n",
        )
    };
    let lib = project("Lib", vec![lib_mod()], vec![]);
    let app = project(
        "App",
        vec![proc_module(
            "Main",
            "Public r As Long\n\
             Sub Main()\n\
             r = Item()\n\
             End Sub\n",
        )],
        vec![referenced("Lib", vec![lib_mod()])],
    );
    assert_eq!(link_run_global0_i32(&[lib, app]), Some(5));
}

#[test]
fn cross_bundle_free_function_applies_named_optional_defaults_between_supplied_args() {
    let lib_mod = || {
        proc_module(
            "LibMod",
            "Public Function Pack(ByVal text As String, Optional SpaceAsPlus As Boolean = False, Optional EncodeUnsafe As Boolean = True, Optional mode As Long = 7) As Long\n\
             Pack = Len(text)\n\
             If SpaceAsPlus Then Pack = Pack + 10\n\
             If EncodeUnsafe Then Pack = Pack + 20\n\
             Pack = Pack + mode * 100\n\
             End Function\n",
        )
    };
    let lib = project("Lib", vec![lib_mod()], vec![]);
    let app = project(
        "App",
        vec![proc_module(
            "Main",
            "Public r As Long\n\
             Sub Main()\n\
             r = Pack(text:=\"abc\", mode:=2)\n\
             End Sub\n",
        )],
        vec![referenced("Lib", vec![lib_mod()])],
    );
    // The named `mode` argument must not leave the middle optionals as Missing:
    // SpaceAsPlus=False and EncodeUnsafe=True still apply.
    assert_eq!(link_run_global0_i32(&[lib, app]), Some(223));
}

#[test]
fn cross_bundle_free_function_rejects_an_omitted_required_arg_at_compile_time() {
    let lib_mod = || {
        proc_module(
            "LibMod",
            "Public Function Needs(ByVal required As Long, Optional bonus As Long = 5) As Long\n\
             Needs = required + bonus\n\
             End Function\n",
        )
    };
    let lib = project("Lib", vec![lib_mod()], vec![]);
    let app = project(
        "App",
        vec![proc_module(
            "Main",
            "Public r As Long\n\
             Sub Main()\n\
             r = Needs()\n\
             End Sub\n",
        )],
        vec![referenced("Lib", vec![lib_mod()])],
    );
    assert_eq!(
        bind_projects_error(&[lib, app]),
        "ArgumentNotOptional { parameter: \"required\" }"
    );
}

#[test]
fn cross_project_enum_type_qualifier_resolves_from_referenced_surface() {
    let lib_mod = || {
        proc_module(
            "LibMod",
            "Public Enum WebMethod\nHttpGet = 0\nHttpPost = 1\nEnd Enum\n\
             Public Function MethodToName(ByVal method As WebMethod) As String\n\
             If method = WebMethod.HttpPost Then\nMethodToName = \"POST\"\nElse\nMethodToName = \"GET\"\nEnd If\n\
             End Function\n",
        )
    };
    let lib = project("Lib", vec![lib_mod()], vec![]);
    let app = project(
        "App",
        vec![proc_module(
            "Main",
            "Public r As Long\n\
             Sub Main()\n\
             If MethodToName(WebMethod.HttpPost) = \"POST\" Then r = 42\n\
             End Sub\n",
        )],
        vec![referenced("Lib", vec![lib_mod()])],
    );
    assert_eq!(link_run_global0_i32(&[lib, app]), Some(42));
}

#[test]
fn cross_project_enum_type_qualifier_can_be_project_qualified() {
    let lib_mod = || {
        proc_module(
            "LibMod",
            "Public Enum WebMethod\nHttpGet = 0\nHttpPost = 1\nEnd Enum\n\
             Public Function IsPost(ByVal method As WebMethod) As Boolean\n\
             IsPost = (method = WebMethod.HttpPost)\n\
             End Function\n",
        )
    };
    let lib = project("Lib", vec![lib_mod()], vec![]);
    let app = project(
        "App",
        vec![proc_module(
            "Main",
            "Public r As Long\n\
             Sub Main()\n\
             If IsPost(Lib.WebMethod.HttpPost) Then r = 42\n\
             End Sub\n",
        )],
        vec![referenced("Lib", vec![lib_mod()])],
    );
    assert_eq!(link_run_global0_i32(&[lib, app]), Some(42));
}

/// A referenced project's standard module with Public variables (dc-jz14k.15), and procedures
/// of that project that read and write them, so a test sees one shared variable from both sides.
fn shared_lib_mod() -> ModuleUnit {
    proc_module(
        "LibMod",
        "Public libCount As Long\n\
         Public libSlots(1 To 3) As Long\n\
         Public libItems As Collection\n\
         Public Function LibCountNow() As Long\nLibCountNow = libCount\nEnd Function\n\
         Public Sub BumpLib()\nlibCount = libCount + 100\nEnd Sub\n\
         Public Function LibSlot(ByVal i As Long) As Long\nLibSlot = libSlots(i)\nEnd Function\n\
         Public Function LibItemCount() As Long\nLibItemCount = libItems.Count\nEnd Function\n",
    )
}

fn shared_lib() -> (SymbolProjectManifest, ReferencedProjectManifest) {
    (
        project("Lib", vec![shared_lib_mod()], vec![]),
        referenced("Lib", vec![shared_lib_mod()]),
    )
}

#[test]
fn referenced_module_variable_binds_unqualified_module_and_project_qualified() {
    // The Public statement: a module's Public variables are available to all procedures in
    // all modules in all applications unless Option Private Module is in effect. The three
    // forms name the one variable Lib's own procedures read and write.
    let (lib, lib_ref) = shared_lib();
    let app = project(
        "App",
        vec![proc_module(
            "Main",
            "Option Explicit\n\
             Public r As Long\n\
             Sub Main()\n\
             \x20   libCount = 1\n\
             \x20   LibMod.libCount = LibMod.libCount + 2\n\
             \x20   Lib.LibMod.libCount = Lib.LibMod.libCount + 4\n\
             \x20   BumpLib\n\
             \x20   r = libCount * 1000 + LibCountNow()\n\
             End Sub\n",
        )],
        vec![lib_ref],
    );
    assert_eq!(link_run_global0_i32(&[lib, app]), Some(107 * 1000 + 107));
}

#[test]
fn referenced_module_variable_passes_byref_array_elements_and_objects() {
    // Passed ByRef the variable itself is passed; an element written through the referencing
    // project is the element Lib reads; an object Set from the referencing project is Lib's.
    let (lib, lib_ref) = shared_lib();
    let app = project(
        "App",
        vec![proc_module(
            "Main",
            "Option Explicit\n\
             Public r As Long\n\
             Private Sub AddTen(ByRef n As Long)\nn = n + 10\nEnd Sub\n\
             Sub Main()\n\
             \x20   libCount = 5\n\
             \x20   AddTen libCount\n\
             \x20   libSlots(2) = 7\n\
             \x20   AddTen libSlots(3)\n\
             \x20   Set libItems = New Collection\n\
             \x20   libItems.Add 1\n\
             \x20   libItems.Add 2\n\
             \x20   r = LibCountNow() * 10000 + LibSlot(2) * 1000 + LibSlot(3) * 10 + LibItemCount()\n\
             End Sub\n",
        )],
        vec![lib_ref],
    );
    assert_eq!(
        link_run_global0_i32(&[lib, app]),
        Some(15 * 10000 + 7 * 1000 + 10 * 10 + 2)
    );
}

#[test]
fn referenced_module_variable_without_option_explicit_is_the_shared_variable() {
    // Without Option Explicit the name still resolves to the referenced variable first: an
    // implicit local is only for a name nothing declares.
    let (lib, lib_ref) = shared_lib();
    let app = project(
        "App",
        vec![proc_module(
            "Main",
            "Public r As Long\nSub Main()\nlibCount = 41\nr = LibCountNow() + 1\nEnd Sub\n",
        )],
        vec![lib_ref],
    );
    assert_eq!(link_run_global0_i32(&[lib, app]), Some(42));
}

#[test]
fn referenced_option_private_module_variable_stays_hidden() {
    let lib_mod = || proc_module("LibMod", "Option Private Module\nPublic gConfig As Long\n");
    for use_site in ["gConfig", "LibMod.gConfig", "Lib.LibMod.gConfig"] {
        let lib = project("Lib", vec![lib_mod()], vec![]);
        let app = project(
            "App",
            vec![proc_module(
                "Main",
                &format!(
                    "Option Explicit\nPublic r As Long\nSub Main()\nr = {use_site}\nEnd Sub\n"
                ),
            )],
            vec![referenced("Lib", vec![lib_mod()])],
        );
        let err = bind_projects_error(&[lib, app]);
        // A qualified use is a member lookup on the module: "Method or data member not found".
        assert!(
            err.contains("VariableNotDefined")
                || err.contains("Unresolved")
                || err.contains("MethodOrDataMemberNotFound"),
            "{use_site}: {err}"
        );
    }
}

#[test]
fn referenced_module_variable_keeps_its_declared_type() {
    // A Long variable read from the referencing project is a Long: Long arithmetic
    // overflows (error 6) rather than widening as a Variant would.
    let (lib, lib_ref) = shared_lib();
    let app = project(
        "App",
        vec![proc_module(
            "Main",
            "Public r As Variant\nSub Main()\nlibCount = 100000\nr = libCount * 100000\nEnd Sub\n",
        )],
        vec![lib_ref],
    );
    link_run_fails(&[lib, app]);
}

#[test]
fn active_module_variable_shadows_referenced_one() {
    // The referencing project's own Public variable of the same name wins over the reference.
    let (lib, lib_ref) = shared_lib();
    let app = project(
        "App",
        vec![
            proc_module(
                "Main",
                "Option Explicit\nPublic r As Long\nSub Main()\nlibCount = 9\nr = libCount * 100 + LibCountNow()\nEnd Sub\n",
            ),
            proc_module("Mine", "Public libCount As Long\n"),
        ],
        vec![lib_ref],
    );
    assert_eq!(link_run_global0_i32(&[lib, app]), Some(900));
}

#[test]
fn referenced_object_variable_keeps_its_own_projects_class() {
    // Lib's `gW As Widget` is Lib's Widget even where the referencing project has a class of
    // the same name: members called through it are Lib's.
    let lib_modules = || {
        vec![
            class_module(
                "Widget",
                "Public Function Name() As String\nName = \"lib\"\nEnd Function\n",
                false,
            ),
            proc_module(
                "LibMod",
                "Public gW As Widget\nPublic Sub InitW()\nSet gW = New Widget\nEnd Sub\n",
            ),
        ]
    };
    let lib = project("Lib", lib_modules(), vec![]);
    let app = project(
        "App",
        vec![
            class_module(
                "Widget",
                "Public Function Pad() As Long\nEnd Function\n\
                 Public Function Name() As String\nName = \"app\"\nEnd Function\n",
                true,
            ),
            proc_module(
                "Main",
                "Option Explicit\nPublic r As Long\nSub Main()\nInitW\n\
                 If gW.Name = \"lib\" Then r = 1 Else r = 2\nEnd Sub\n",
            ),
        ],
        vec![referenced("Lib", lib_modules())],
    );
    assert_eq!(link_run_global0_i32(&[lib, app]), Some(1));
}

#[test]
fn module_qualified_call_resolves_when_qualifier_also_names_a_sub() {
    // The entry-shim shape that made the SQLiteForExcel demo recurse infinitely: the
    // closure loader injects a `Sub Main` shim that does `Call Main.Main`, and the
    // project's own entry is module `Main`'s `Sub Main`. The shim's `Main.Main` must
    // resolve the module-qualified `Main.Main` proc — NOT bind the receiver `Main` as
    // the (shim's own) `Main` sub and self-recurse. `ids.entry()` picks the first
    // `Main` (the shim, module-first), so the shim is the entry here.
    let app = project(
        "App",
        vec![
            proc_module("Shim", "Public Sub Main()\n    Call Main.Main\nEnd Sub\n"),
            proc_module(
                "Main",
                "Public r As Long\nPublic Sub Main()\n    r = 7\nEnd Sub\n",
            ),
        ],
        vec![],
    );
    assert_eq!(link_run_global0_i32(&[app]), Some(7));
}

#[test]
fn module_qualified_call_with_conditional_compilation_resolves_named_proc() {
    // The SQLiteForExcel shape: the called module has `#If Win64`-wrapped proc
    // signatures (each proc declared twice, one branch blanked by cond-comp) before
    // and around the target. If cond-comp desyncs proc-decl ↔ ProcId alignment, the
    // qualified call lands on the wrong proc (the demo recursed into `Main`).
    let helper = "Public r As Long\n\
         #If Win64 Then\n\
         Public Sub First(ByVal a As LongPtr)\n\
         #Else\n\
         Public Sub First(ByVal a As Long)\n\
         #End If\n\
         End Sub\n\
         #If Win64 Then\n\
         Public Sub Go()\n\
         #Else\n\
         Public Sub Go()\n\
         #End If\n\
         \x20   r = 42\n\
         End Sub\n";
    let app = project(
        "App",
        vec![
            proc_module("Main", "Sub Main()\n    Call Helper.Go\nEnd Sub\n"),
            proc_module("Helper", helper),
        ],
        vec![],
    );
    assert_eq!(link_run_global0_i32(&[app]), Some(42));
}

#[test]
fn module_qualified_call_from_main_resolves_the_named_proc() {
    // `Call Helper.Go` from `Sub Main` (in module `Main`) must invoke `Helper.Go`,
    // NOT recurse into `Main` (proc 0). Regression for the SQLiteForExcel demo's
    // `Main` → `Call Sqlite3Demo.AllTests` infinite recursion.
    let app = project(
        "App",
        vec![
            proc_module(
                "Main",
                "Public r As Long\nSub Main()\n    Call Helper.Go\nEnd Sub\n",
            ),
            proc_module("Helper", "Public Sub Go()\n    r = 42\nEnd Sub\n"),
        ],
        vec![],
    );
    assert_eq!(link_run_global0_i32(&[app]), Some(42));
}

// ── Predeclared instances (VB_PredeclaredId) ─────────────────────────────────

#[test]
fn predeclared_instance_singleton_in_active_project() {
    // A `VB_PredeclaredId` class is reachable as a global singleton by its module
    // name; its per-instance state persists across accesses (it is one instance,
    // created on first use), distinct from `New`.
    let app = project(
        "App",
        vec![
            proc_module(
                "Main",
                "Public r As Long\n\
                 Sub Main()\n\
                 \x20   Counter.Bump\n\
                 \x20   Counter.Bump\n\
                 \x20   Counter.Bump\n\
                 \x20   r = Counter.Total\n\
                 End Sub\n",
            ),
            predeclared_class_module(
                "Counter",
                "Private n As Long\n\
                 Public Sub Bump()\nn = n + 1\nEnd Sub\n\
                 Public Property Get Total() As Long\nTotal = n\nEnd Property\n",
            ),
        ],
        vec![],
    );
    // Three Bump()s on the one singleton → Total = 3 (a fresh instance would be 0).
    assert_eq!(link_run_global0_i32(&[app]), Some(3));
}

#[test]
fn predeclared_instance_reset_to_nothing_recreates_active_singleton() {
    let app = project(
        "App",
        vec![
            proc_module(
                "Main",
                "Public r As Long\n\
                 Sub Main()\n\
                 \x20   Counter.Bump\n\
                 \x20   r = Counter.Total\n\
                 \x20   Set Counter = Nothing\n\
                 \x20   Counter.Bump\n\
                 \x20   r = r + Counter.Total * 10\n\
                 End Sub\n",
            ),
            predeclared_class_module(
                "Counter",
                "Private n As Long\n\
                 Public Sub Bump()\nn = n + 1\nEnd Sub\n\
                 Public Property Get Total() As Long\nTotal = n\nEnd Property\n",
            ),
        ],
        vec![],
    );
    // First singleton reaches 1, reset clears it, then the replacement reaches 1.
    assert_eq!(link_run_global0_i32(&[app]), Some(11));
}

#[test]
fn predeclared_new_makes_independent_instance() {
    // `New <predeclared class>` allocates a fresh instance, independent of the
    // global singleton — bumping the new one does not change the singleton's state.
    let app = project(
        "App",
        vec![
            proc_module(
                "Main",
                "Public r As Long\n\
                 Sub Main()\n\
                 \x20   Dim fresh As Counter\n\
                 \x20   Set fresh = New Counter\n\
                 \x20   fresh.Bump\n\
                 \x20   fresh.Bump\n\
                 \x20   Counter.Bump\n\
                 \x20   r = Counter.Total + fresh.Total * 10\n\
                 End Sub\n",
            ),
            predeclared_class_module(
                "Counter",
                "Private n As Long\n\
                 Public Sub Bump()\nn = n + 1\nEnd Sub\n\
                 Public Property Get Total() As Long\nTotal = n\nEnd Property\n",
            ),
        ],
        vec![],
    );
    // singleton.Total = 1, fresh.Total = 2 → 1 + 2*10 = 21.
    assert_eq!(link_run_global0_i32(&[app]), Some(21));
}

#[test]
fn cross_project_predeclared_instance_property() {
    // A referenced project exposes a `VB_PredeclaredId` class; the active project
    // reaches its singleton by bare name and reads a `Property Get` — exactly the
    // `ThisWorkbook.Path` shape. The instance lives in (and dispatches into) the
    // referenced project's bundle.
    let host = || {
        predeclared_class_module(
            "HostEnv",
            "Public Property Get Answer() As Long\nAnswer = 42\nEnd Property\n",
        )
    };
    let lib = project("Lib", vec![host()], vec![]);
    let app = project(
        "App",
        vec![proc_module(
            "Main",
            "Public r As Long\nSub Main()\nr = HostEnv.Answer\nEnd Sub\n",
        )],
        vec![referenced("Lib", vec![host()])],
    );
    assert_eq!(link_run_global0_i32(&[lib, app]), Some(42));
}

#[test]
fn cross_project_predeclared_reset_to_nothing_recreates_referenced_singleton() {
    let host = || {
        predeclared_class_module(
            "HostEnv",
            "Private n As Long\n\
             Public Sub Bump()\nn = n + 1\nEnd Sub\n\
             Public Property Get Total() As Long\nTotal = n\nEnd Property\n",
        )
    };
    let lib = project("Lib", vec![host()], vec![]);
    let app = project(
        "App",
        vec![proc_module(
            "Main",
            "Public r As Long\n\
             Sub Main()\n\
             \x20   HostEnv.Bump\n\
             \x20   r = HostEnv.Total\n\
             \x20   Set HostEnv = Nothing\n\
             \x20   HostEnv.Bump\n\
             \x20   r = r + HostEnv.Total * 10\n\
             End Sub\n",
        )],
        vec![referenced("Lib", vec![host()])],
    );
    assert_eq!(link_run_global0_i32(&[lib, app]), Some(11));
}

#[test]
fn cross_project_predeclared_string_property_returns_intact() {
    // A cross-bundle `Property Get … As String` on a predeclared instance, then a
    // `+` string concat — exactly the SQLiteForExcel `ThisWorkbook.Path + "\x64"`
    // shape. The returned BStr must cross the bundle boundary intact (a corrupted
    // length would make the concat allocate gigabytes). Asserting on `Len` keeps the
    // i32 harness.
    let host = || {
        predeclared_class_module(
            "HostEnv",
            "Public Property Get Path() As String\nPath = \"abc\"\nEnd Property\n",
        )
    };
    let lib = project("Lib", vec![host()], vec![]);
    let app = project(
        "App",
        vec![proc_module(
            "Main",
            "Public r As Long\nSub Main()\nr = Len(HostEnv.Path + \"def\")\nEnd Sub\n",
        )],
        vec![referenced("Lib", vec![host()])],
    );
    // Len("abc" + "def") = 6.
    assert_eq!(link_run_global0_i32(&[lib, app]), Some(6));
}

#[test]
fn cross_project_predeclared_string_through_optional_byval_param() {
    // The exact `SQLite3Initialize(ThisWorkbook.Path + "\x64")` shape: a cross-bundle
    // predeclared `Property Get … As String` result is passed through another proc's
    // `Optional ByVal … As String` parameter and then string-manipulated. A corrupted
    // BStr length here would make the inner concat allocate gigabytes.
    let host = || {
        predeclared_class_module(
            "HostEnv",
            "Public Property Get Path() As String\nPath = \"abc\"\nEnd Property\n",
        )
    };
    let lib = project("Lib", vec![host()], vec![]);
    let app = project(
        "App",
        vec![proc_module(
            "Main",
            "Public r As Long\n\
             Sub Main()\n\
             \x20   r = Init(HostEnv.Path + \"\\x64\")\n\
             End Sub\n\
             Function Init(Optional ByVal libDir As String) As Long\n\
             \x20   If libDir = \"\" Then libDir = \"default\"\n\
             \x20   If Right(libDir, 1) <> \"\\\" Then libDir = libDir & \"\\\"\n\
             \x20   Init = Len(libDir + \"SQLite3.dll\")\n\
             End Function\n",
        )],
        vec![referenced("Lib", vec![host()])],
    );
    // libDir = "abc\x64" -> "abc\x64\" (8); Len("abc\x64\SQLite3.dll") = 8 + 11 = 19.
    assert_eq!(link_run_global0_i32(&[lib, app]), Some(19));
}

#[test]
fn cross_project_predeclared_instance_persists_state() {
    // The referenced predeclared singleton holds state across accesses from the
    // active project (one shared instance in the owning bundle).
    let host = || {
        predeclared_class_module(
            "HostEnv",
            "Private mHits As Long\n\
             Public Sub Touch()\nmHits = mHits + 1\nEnd Sub\n\
             Public Property Get Hits() As Long\nHits = mHits\nEnd Property\n",
        )
    };
    let lib = project("Lib", vec![host()], vec![]);
    let app = project(
        "App",
        vec![proc_module(
            "Main",
            "Public r As Long\n\
             Sub Main()\n\
             \x20   HostEnv.Touch\n\
             \x20   HostEnv.Touch\n\
             \x20   r = HostEnv.Hits\n\
             End Sub\n",
        )],
        vec![referenced("Lib", vec![host()])],
    );
    assert_eq!(link_run_global0_i32(&[lib, app]), Some(2));
}

#[test]
fn cross_project_default_member_bare_let_get_preserves_object_reference() {
    // A referenced coclass publishes a VB_UserMemId=0 scalar property. The active
    // project should use that default member in Let/value contexts while `Set`
    // assignments keep the cross-bundle object reference.
    let widget = || {
        class_module(
            "Widget",
            "Private mV As Long\n\
             Public Property Get Value() As Long\nValue = mV\nEnd Property\n\
             Attribute Value.VB_UserMemId = 0\n\
             Public Property Let Value(ByVal v As Long)\nmV = v\nEnd Property\n\
             Attribute Value.VB_UserMemId = 0\n",
            true,
        )
    };
    let lib = project("Lib", vec![widget()], vec![]);
    let app = project(
        "App",
        vec![proc_module(
            "Main",
            "Public r As Long\n\
             Sub Main()\n\
             \x20   Dim src As Widget\n\
             \x20   Dim dst As Widget\n\
             \x20   Dim mirror As Widget\n\
             \x20   Set src = New Lib.Widget\n\
             \x20   Set dst = New Lib.Widget\n\
             \x20   src = 7\n\
             \x20   dst = src\n\
             \x20   Set mirror = dst\n\
             \x20   mirror = 9\n\
             \x20   r = dst\n\
             End Sub\n",
        )],
        vec![referenced("Lib", vec![widget()])],
    );
    assert_eq!(link_run_global0_i32(&[lib, app]), Some(9));
}

#[test]
fn cross_project_default_member_property_let_assigned_value_is_byval_even_when_declared_byref() {
    let widget = || {
        class_module(
            "Widget",
            "Public Property Get Value() As Long\nValue = 0\nEnd Property\n\
             Attribute Value.VB_UserMemId = 0\n\
             Public Property Let Value(ByRef v As Long)\nEnd Property\n\
             Attribute Value.VB_UserMemId = 0\n",
            true,
        )
    };
    let lib = project("Lib", vec![widget()], vec![]);
    let app = project(
        "App",
        vec![proc_module(
            "Main",
            "Sub Main()\n\
             \x20   Dim w As Widget\n\
             \x20   Set w = New Lib.Widget\n\
             \x20   w = 3\n\
             End Sub\n",
        )],
        vec![referenced("Lib", vec![widget()])],
    );
    let programs = bind_projects(&[lib, app], &NullTypeLibs).expect("bind_projects");
    let app_program = programs
        .iter()
        .find(|program| program.unit_name == "App")
        .expect("App program");
    let mut lowered_args = None;
    for proc in &app_program.procs {
        for stmt in &proc.body {
            let CoreStmt::Eval(CoreValue::Call { callee, args }) = stmt else {
                continue;
            };
            if matches!(
                callee,
                CoreCallee::LateDispatch {
                    name,
                    kind: Some(calcvba_bundle::ProjectMemberKind::PropertyLet),
                    default_member: false,
                    ..
                } if name == "Value"
            ) && args.len() == 2
            {
                lowered_args = Some(args.as_slice());
            }
        }
    }
    let args = lowered_args.expect("cross-project default-member PropertyLet call");
    assert!(
        matches!(args.first(), Some(CoreArg::ByVal(_))),
        "receiver should be passed as a value argument, got {args:?}"
    );
    assert!(
        matches!(
            args.get(1),
            Some(CoreArg::ByVal(CoreValue::Const(CoreConst::I16(3))))
        ),
        "assigned default-member value should lower as trailing ByVal runtime value, got {args:?}"
    );
}

#[test]
fn cross_project_default_member_property_set_assigned_object_is_byval_even_when_declared_byref() {
    let box_cls = || {
        class_module(
            "Box",
            "Public Property Get Item(ByRef i As Long) As Thing\nSet Item = Nothing\nEnd Property\n\
             Attribute Item.VB_UserMemId = 0\n\
             Public Property Set Item(ByRef i As Long, ByRef value As Thing)\nEnd Property\n\
             Attribute Item.VB_UserMemId = 0\n",
            true,
        )
    };
    let thing = || class_module("Thing", "Public Sub Touch()\nEnd Sub\n", true);
    let lib_modules = || vec![box_cls(), thing()];
    let lib = project("Lib", lib_modules(), vec![]);
    let app = project(
        "App",
        vec![proc_module(
            "Main",
            "Sub Main()\n\
             \x20   Dim b As Box\n\
             \x20   Dim t As Thing\n\
             \x20   Dim target As Long\n\
             \x20   Set b = New Lib.Box\n\
             \x20   Set t = New Lib.Thing\n\
             \x20   Set b(target) = t\n\
             End Sub\n",
        )],
        vec![referenced("Lib", lib_modules())],
    );
    let programs = bind_projects(&[lib, app], &NullTypeLibs).expect("bind_projects");
    let app_program = programs
        .iter()
        .find(|program| program.unit_name == "App")
        .expect("App program");
    let mut lowered_args = None;
    for proc in &app_program.procs {
        for stmt in &proc.body {
            let CoreStmt::Eval(CoreValue::Call { callee, args }) = stmt else {
                continue;
            };
            if matches!(
                callee,
                CoreCallee::LateDispatch {
                    name,
                    kind: Some(calcvba_bundle::ProjectMemberKind::PropertySet),
                    default_member: false,
                    ..
                } if name == "Item"
            ) && args.len() == 3
            {
                lowered_args = Some(args.as_slice());
            }
        }
    }
    let args = lowered_args.expect("cross-project default-member PropertySet call");
    assert!(
        matches!(args.first(), Some(CoreArg::ByVal(_))),
        "receiver should be passed as a value argument, got {args:?}"
    );
    assert!(
        matches!(args.get(1), Some(CoreArg::ByRef(_))),
        "indexed argument should retain the declared ByRef mode, got {args:?}"
    );
    assert!(
        matches!(args.get(2), Some(CoreArg::ByVal(_))),
        "assigned default-member Property Set object should lower as trailing ByVal runtime value, got {args:?}"
    );
}

#[test]
fn cross_project_named_property_set_reorders_index_args_before_value() {
    let box_cls = || {
        class_module(
            "Box",
            "Public Property Get Item(ByVal first As Long, ByVal second As Long) As Thing\n\
             Set Item = Nothing\nEnd Property\n\
             Attribute Item.VB_UserMemId = 0\n\
             Public Property Set Item(ByVal first As Long, ByVal second As Long, ByRef value As Thing)\n\
             End Property\n\
             Attribute Item.VB_UserMemId = 0\n",
            true,
        )
    };
    let thing = || class_module("Thing", "Public Sub Touch()\nEnd Sub\n", true);
    let lib_modules = || vec![box_cls(), thing()];
    let lib = project("Lib", lib_modules(), vec![]);
    let app = project(
        "App",
        vec![proc_module(
            "Main",
            "Sub Main()\n\
             \x20   Dim b As Box\n\
             \x20   Dim t As Thing\n\
             \x20   Set b = New Lib.Box\n\
             \x20   Set t = New Lib.Thing\n\
             \x20   Set b.Item(second := 4, first := 3) = t\n\
             \x20   Set b(second := 2, first := 1) = t\n\
             End Sub\n",
        )],
        vec![referenced("Lib", lib_modules())],
    );
    let programs = bind_projects(&[lib, app], &NullTypeLibs).expect("bind_projects");
    let app_program = programs
        .iter()
        .find(|program| program.unit_name == "App")
        .expect("App program");
    let mut lowered_arg_sets = Vec::new();
    for proc in &app_program.procs {
        for stmt in &proc.body {
            let CoreStmt::Eval(CoreValue::Call { callee, args }) = stmt else {
                continue;
            };
            if matches!(
                callee,
                CoreCallee::LateDispatch {
                    name,
                    kind: Some(calcvba_bundle::ProjectMemberKind::PropertySet),
                    default_member: false,
                    ..
                } if name == "Item"
            ) && args.len() == 4
            {
                lowered_arg_sets.push(args.as_slice());
            }
        }
    }
    let has_ordered_property_set = |first: i16, second: i16| {
        lowered_arg_sets.iter().any(|args| {
            matches!(args.first(), Some(CoreArg::ByVal(_)))
                && matches!(
                    args.get(1).and_then(|arg| core_arg_const(arg)),
                    Some(CoreConst::I16(n)) if *n == first
                )
                && matches!(
                    args.get(2).and_then(|arg| core_arg_const(arg)),
                    Some(CoreConst::I16(n)) if *n == second
                )
                && matches!(args.get(3), Some(CoreArg::ByVal(_)))
        })
    };
    assert!(
        has_ordered_property_set(3, 4),
        "explicit indexed Property Set should reorder named index args before trailing ByVal object, got {lowered_arg_sets:?}"
    );
    assert!(
        has_ordered_property_set(1, 2),
        "default-member Property Set should reorder named index args before trailing ByVal object, got {lowered_arg_sets:?}"
    );
}

#[test]
fn cross_project_property_let_does_not_fallback_to_getter() {
    let widget = || {
        class_module(
            "Widget",
            "Public Property Get Value() As Long\nValue = 1\nEnd Property\n",
            true,
        )
    };
    let lib = project("Lib", vec![widget()], vec![]);
    let app = project(
        "App",
        vec![proc_module(
            "Main",
            "Sub Main()\n\
             \x20   Dim w As Widget\n\
             \x20   Set w = New Lib.Widget\n\
             \x20   w.Value = 10\n\
             End Sub\n",
        )],
        vec![referenced("Lib", vec![widget()])],
    );
    let err = bind_projects_error(&[lib, app]);
    assert!(
        err.contains("Value") || err.contains("PropertyLet"),
        "get-only cross-project property assignment should not bind through the getter: {err}"
    );
}

// ── Multi-level chain + diamond ──────────────────────────────────────────────

#[test]
fn multi_level_chain_a_b_c() {
    // A → B → C: A calls a B function that itself calls a C function. Each project
    // is bound from its own manifest (carrying its transitive reference source); the
    // transitive imports compose at link time.
    let c = || {
        referenced(
            "C",
            vec![proc_module(
                "CMod",
                "Public Function CVal() As Long\nCVal = 100\nEnd Function\n",
            )],
        )
    };
    let b_modules = vec![proc_module(
        "BMod",
        "Public Function BVal() As Long\nBVal = CVal() + 1\nEnd Function\n",
    )];
    let c_proj = project("C", c().modules, vec![]);
    let b_proj = project("B", b_modules.clone(), vec![c()]);
    let a_proj = project(
        "A",
        vec![proc_module(
            "Main",
            "Public r As Long\nSub Main()\nr = BVal()\nEnd Sub\n",
        )],
        vec![referenced("B", b_modules)],
    );
    // r = B.BVal() = C.CVal() + 1 = 101, computed across three bundles.
    assert_eq!(link_run_global0_i32(&[c_proj, b_proj, a_proj]), Some(101));
}

#[test]
fn diamond_a_b_d_a_c_d_links_d_once() {
    // A → B → D and A → C → D: D is referenced via two paths. `Vm3::link` resolves
    // both B's and C's import of D to the single loaded D bundle (D links once).
    let d = || {
        referenced(
            "D",
            vec![proc_module(
                "DMod",
                "Public Function DVal() As Long\nDVal = 50\nEnd Function\n",
            )],
        )
    };
    let b_modules = vec![proc_module(
        "BMod",
        "Public Function BFromD() As Long\nBFromD = DVal()\nEnd Function\n",
    )];
    let c_modules = vec![proc_module(
        "CMod",
        "Public Function CFromD() As Long\nCFromD = DVal()\nEnd Function\n",
    )];
    let d_proj = project("D", d().modules, vec![]);
    let b_proj = project("B", b_modules.clone(), vec![d()]);
    let c_proj = project("C", c_modules.clone(), vec![d()]);
    let a_proj = project(
        "A",
        vec![proc_module(
            "Main",
            "Public r As Long\nSub Main()\nr = BFromD() + CFromD()\nEnd Sub\n",
        )],
        vec![referenced("B", b_modules), referenced("C", c_modules)],
    );
    // r = D.DVal() + D.DVal() = 100; both paths resolve to the one D bundle.
    assert_eq!(
        link_run_global0_i32(&[d_proj, b_proj, c_proj, a_proj]),
        Some(100)
    );
}
