//! A project's worksheet functions called with worksheet values, as Excel's recalculation calls
//! them through the XLL.

use std::sync::Arc;

use calcvba_excel::udf::{Registrar, Registrations, Run, UdfHost, Unregister};
use calcvba_excel::xloper::{XLERR_NA, XLERR_VALUE, XlValue};
use calcvba_symbol::manifest as sym;

pub const UDFS: &str = "Attribute VB_Name = \"Udfs\"\r\n\
Public Function Twice(ByVal x As Double) As Double\r\n\
    Twice = x * 2\r\n\
End Function\r\n\
\r\n\
Public Function Greet(Optional ByVal name As String = \"world\") As String\r\n\
    Greet = \"Hello \" & name\r\n\
End Function\r\n\
\r\n\
Public Function Kind(Optional v As Variant) As String\r\n\
    If IsMissing(v) Then Kind = \"Missing\" Else Kind = TypeName(v)\r\n\
End Function\r\n\
\r\n\
Public Function Total(ParamArray xs() As Variant) As Double\r\n\
    Dim v As Variant\r\n\
    For Each v In xs\r\n\
        Total = Total + v\r\n\
    Next\r\n\
End Function\r\n\
\r\n\
Public Function Fails() As Double\r\n\
    Err.Raise 5\r\n\
End Function\r\n\
\r\n\
Public Function NotAvailable() As Variant\r\n\
    NotAvailable = CVErr(2042)\r\n\
End Function\r\n\
\r\n\
Public Function Pair() As Variant\r\n\
    Pair = Array(1, \"b\")\r\n\
End Function\r\n\
\r\n\
Private Function Hidden() As Double\r\n\
    Hidden = 1\r\n\
End Function\r\n";

pub fn manifest(modules: &[(&str, &str)]) -> sym::SymbolProjectManifest {
    sym::SymbolProjectManifest {
        project_name: "VBAProject".into(),
        project_kind: sym::ProjectKind::Library,
        modules: modules
            .iter()
            .map(|(name, source)| sym::ModuleUnit {
                module_name: (*name).into(),
                module_kind: sym::ModuleKind::Procedural,
                attributes: sym::ModuleAttributes::named(*name),
                source: (*source).into(),
            })
            .collect(),
        references: vec![],
        reference_projects: vec![],
        conditional_constants: Default::default(),
        conditional_compilation_target: Default::default(),
        codepage: None,
    }
}

pub fn host(modules: &[(&str, &str)], run: Run) -> UdfHost {
    UdfHost::load(
        &manifest(modules),
        Arc::new(calcvba_symbol::CatalogTypeLibResolver),
        None,
        run,
    )
    .unwrap()
}

pub fn call(host: &UdfHost, name: &str, args: &[XlValue]) -> XlValue {
    let index = host
        .functions()
        .iter()
        .position(|f| f.name == name)
        .unwrap_or_else(|| panic!("no worksheet function {name}"));
    host.call(index, args)
}

#[test]
fn the_projects_public_functions_are_its_worksheet_functions() {
    for run in [Run::Vm3, Run::Debugging] {
        let host = host(&[("Udfs", UDFS)], run);
        let names: Vec<&str> = host.functions().iter().map(|f| f.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "Twice",
                "Greet",
                "Kind",
                "Total",
                "Fails",
                "NotAvailable",
                "Pair"
            ]
        );
        assert_eq!(host.functions()[0].argument_names(), ["x"]);
    }
}

#[test]
fn a_function_of_the_same_name_in_two_modules_is_called_by_its_module() {
    let other = "Attribute VB_Name = \"Other\"\r\nPublic Function Twice(ByVal x As Double) As Double\r\n    Twice = x * 20\r\nEnd Function\r\n";
    let host = host(&[("Udfs", UDFS), ("Other", other)], Run::Vm3);
    assert_eq!(
        call(&host, "Udfs.Twice", &[XlValue::Num(1.0)]),
        XlValue::Num(2.0)
    );
    assert_eq!(
        call(&host, "Other.Twice", &[XlValue::Num(1.0)]),
        XlValue::Num(20.0)
    );
}

#[test]
fn worksheet_arguments_convert_to_the_declared_types() {
    let host = host(&[("Udfs", UDFS)], Run::Vm3);
    assert_eq!(
        call(&host, "Twice", &[XlValue::Num(5.0)]),
        XlValue::Num(10.0)
    );
    // An empty cell is Empty, 0 as a Double; TRUE is -1.
    assert_eq!(call(&host, "Twice", &[XlValue::Nil]), XlValue::Num(0.0));
    assert_eq!(
        call(&host, "Twice", &[XlValue::Bool(true)]),
        XlValue::Num(-2.0)
    );
    assert_eq!(
        call(&host, "Twice", &[XlValue::text("4")]),
        XlValue::Num(8.0)
    );
    // What the parameter cannot take, a missing required argument and one too many fail
    // before the function runs.
    for args in [
        vec![XlValue::text("abc")],
        vec![XlValue::Err(XLERR_NA)],
        vec![XlValue::Missing],
        vec![],
        vec![XlValue::Num(1.0), XlValue::Num(2.0)],
    ] {
        assert_eq!(
            call(&host, "Twice", &args),
            XlValue::Err(XLERR_VALUE),
            "{args:?}"
        );
    }
    // Trailing omitted arguments are no arguments.
    assert_eq!(
        call(&host, "Twice", &[XlValue::Num(1.0), XlValue::Missing]),
        XlValue::Num(2.0)
    );
}

#[test]
fn omitted_optional_arguments_take_their_defaults() {
    let host = host(&[("Udfs", UDFS)], Run::Vm3);
    assert_eq!(call(&host, "Greet", &[]), XlValue::text("Hello world"));
    assert_eq!(
        call(&host, "Greet", &[XlValue::Missing]),
        XlValue::text("Hello world")
    );
    assert_eq!(
        call(&host, "Greet", &[XlValue::text("you")]),
        XlValue::text("Hello you")
    );
    assert_eq!(call(&host, "Kind", &[]), XlValue::text("Missing"));
}

#[test]
fn variant_arguments_keep_the_worksheet_values_type() {
    let host = host(&[("Udfs", UDFS)], Run::Vm3);
    for (arg, kind) in [
        (XlValue::Num(1.0), "Double"),
        (XlValue::text("a"), "String"),
        (XlValue::Bool(false), "Boolean"),
        (XlValue::Err(XLERR_NA), "Error"),
        (XlValue::Nil, "Empty"),
        (
            XlValue::Multi {
                rows: 1,
                columns: 2,
                values: vec![XlValue::Num(1.0), XlValue::Num(2.0)],
            },
            "Variant()",
        ),
    ] {
        assert_eq!(call(&host, "Kind", &[arg]), XlValue::text(kind));
    }
    assert_eq!(
        call(
            &host,
            "Total",
            &[XlValue::Num(1.0), XlValue::Num(2.0), XlValue::Num(3.0)]
        ),
        XlValue::Num(6.0)
    );
    assert_eq!(call(&host, "Total", &[]), XlValue::Num(0.0));
}

#[test]
fn results_and_errors_become_worksheet_values() {
    for run in [Run::Vm3, Run::Debugging] {
        let host = host(&[("Udfs", UDFS)], run);
        // An unhandled run-time error is #VALUE!; a returned CVErr keeps its code.
        assert_eq!(call(&host, "Fails", &[]), XlValue::Err(XLERR_VALUE));
        assert_eq!(call(&host, "NotAvailable", &[]), XlValue::Err(XLERR_NA));
        assert_eq!(
            call(&host, "Pair", &[]),
            XlValue::Multi {
                rows: 1,
                columns: 2,
                values: vec![XlValue::Num(1.0), XlValue::text("b")],
            }
        );
    }
}

#[test]
fn a_project_file_loads_and_names_the_files_its_modules_compiled_from() {
    let dir = std::env::temp_dir().join(format!("calcvba-excel-load-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("Udfs.bas"), UDFS).unwrap();
    std::fs::write(
        dir.join("Udfs.basproj"),
        "<Project><PropertyGroup><ProjectName>VBAProject</ProjectName><OutputType>Library</OutputType></PropertyGroup><ItemGroup><Module Include=\"Udfs.bas\"/></ItemGroup></Project>",
    )
    .unwrap();
    let loaded = UdfHost::load_file(
        &dir.join("Udfs.basproj"),
        Arc::new(calcvba_symbol::CatalogTypeLibResolver),
        None,
        Run::Debugging,
    );
    let _ = std::fs::remove_dir_all(&dir);
    let (host, paths) = loaded.unwrap();
    assert_eq!(host.functions().len(), 7);
    assert_eq!(
        call(&host, "Twice", &[XlValue::Num(2.0)]),
        XlValue::Num(4.0)
    );
    // A standard module compiles from its file's text as read: the IDE opens that file.
    assert_eq!(paths.len(), 1, "{paths:?}");
    assert_eq!(paths[0].0, "Udfs");
    assert!(paths[0].1.ends_with("Udfs.bas"), "{paths:?}");
}

/// Excel calls a worksheet function with at most 255 arguments. Each function is registered
/// with as many as `xlfRegister` takes, so a formula with more arguments than the function has
/// parameters is accepted and gives `#VALUE!`, as for a VBA worksheet function.
#[test]
fn every_function_is_registered_with_excels_255_arguments() {
    let host = host(&[("Udfs", UDFS)], Run::Vm3);
    assert_eq!(calcvba_excel::udf::MAX_ARGUMENTS, 255);
    let mut registrar = Registrar::default();
    for (index, function) in host.functions().iter().enumerate() {
        let mut texts = Vec::new();
        let registered = registrar.register(function, |types| {
            texts.push(types.to_string());
            Some(index as f64)
        });
        assert_eq!(registered, Some((index as f64, 255)), "{}", function.name);
        assert_eq!(texts.len(), 1);
        assert_eq!(texts[0].len(), 256);
        // A value result; Twice's Double and Greet's String parameters take values (`Q`); a
        // Variant or ParamArray parameter and the arguments past the last parameter take
        // references too (`U`: references/bd-ucdvc).
        let values = match function.name.as_str() {
            "Twice" | "Greet" => 2,
            _ => 1,
        };
        assert_eq!(texts[0][..values], "Q".repeat(values), "{}", function.name);
        assert!(
            texts[0][values..].chars().all(|c| c == 'U'),
            "{}: {}",
            function.name,
            texts[0]
        );
    }
    assert_eq!(registrar.arguments(), 255);
    let twice = &host.functions()[0];
    assert_eq!(twice.argument_text(), "x");
}

/// xll1 X6 rerun (vbe2, Excel 16.0.20625): the build that registered every function with 255
/// arguments (a type text of 256 characters) registered none. The registrar asks Excel first
/// for the widest registration it takes, through a probe it registers and takes back: 255,
/// then 254 (a type text of 255 characters), and every function is registered with that.
#[test]
fn excel_refusing_255_arguments_registers_every_function_with_254() {
    let host = host(&[("Udfs", UDFS)], Run::Vm3);
    let mut probes = Vec::new();
    let mut registrar = Registrar::negotiate(|types| {
        probes.push(types.len() - 1);
        types.len() <= 255
    });
    assert_eq!(probes, [255, 254]);
    assert_eq!(registrar.arguments(), 254);
    for (index, function) in host.functions().iter().enumerate() {
        let mut texts = Vec::new();
        let registered = registrar.register(function, |types| {
            texts.push(types.len());
            Some(index as f64)
        });
        assert_eq!(registered, Some((index as f64, 254)), "{}", function.name);
        assert_eq!(texts, [255], "{}", function.name);
    }
}

/// cvr1 (09:09) finding 14: the search halved after 254 and settled on 15 where Excel took
/// 16, so a `ParamArray` function lost its sixteenth argument. The probe finds the widest
/// width Excel takes, whatever it is, and a function registered there takes that many.
#[test]
fn the_registrar_finds_the_widest_registration_excel_takes() {
    let host = host(&[("Udfs", UDFS)], Run::Vm3);
    for widest in [255, 254, 253, 200, 128, 127, 16, 1] {
        let mut probes = Vec::new();
        let registrar = Registrar::negotiate(|types| {
            probes.push(types.len() - 1);
            types.len() - 1 <= widest
        });
        assert_eq!(registrar.arguments(), widest, "probes {probes:?}");
        assert!(probes.len() <= 10, "{widest}: {probes:?}");
    }
    let mut probes = Vec::new();
    let mut registrar = Registrar::negotiate(|types| {
        probes.push(types.len() - 1);
        types.len() <= 17
    });
    assert_eq!(probes, [255, 254, 127, 63, 31, 15, 23, 19, 17, 16]);
    let total = host
        .functions()
        .iter()
        .position(|function| function.name == "Total")
        .unwrap();
    let registered = registrar.register(&host.functions()[total], |types| {
        (types.len() <= 17).then_some(1.0)
    });
    assert_eq!(registered, Some((1.0, 16)));
    let sixteen: Vec<XlValue> = (1..=16).map(|n| XlValue::Num(f64::from(n))).collect();
    assert_eq!(host.call(total, &sixteen), XlValue::Num(136.0));
}

/// Excel's registrations as Microsoft documents them: `xlfRegister` of a function text gives a
/// register id and defines the text as a name, which the Function Wizard lists when its latest
/// registration has macro type 1 (0: "Listed in the Function Wizard: No"). Deleting the name
/// does nothing ("You cannot delete these names once they are Registered", the xlAutoClose
/// page; Excel 16.0.20625, vbe2 X8 and rvf6 W3, whatever `xlfSetName` answers).
#[derive(Default)]
struct Excel {
    registered: Vec<f64>,
    names: Vec<(String, bool)>,
    next: f64,
    calls: Vec<String>,
}

impl Excel {
    fn register(&mut self, text: Option<&str>, listed: bool) -> f64 {
        self.next += 1.0;
        self.registered.push(self.next);
        if let Some(text) = text {
            self.names.retain(|(name, _)| name != text);
            self.names.push((text.to_string(), listed));
        }
        self.next
    }

    /// The XLL's call that takes a registration back.
    fn call(&mut self, call: Unregister<'_>) -> bool {
        self.calls.push(format!("{call:?}"));
        match call {
            Unregister::Hide(text) => {
                let hidden = self.register(Some(text), false);
                self.registered.retain(|id| *id != hidden);
                true
            }
            Unregister::Id(id) => {
                self.registered.retain(|registered| *registered != id);
                true
            }
            Unregister::Name(_) => true,
        }
    }

    fn listed(&self) -> Vec<&str> {
        let listed = self.names.iter().filter(|(_, listed)| *listed);
        listed.map(|(name, _)| name.as_str()).collect()
    }
}

/// cvr1 finding 17 (dc-ilbmy): the XLL's unload unregisters every function it registered and
/// deletes its name, as Microsoft's xlfUnregister (Form 1) page says. Excel keeps the name all
/// the same, so the unload first registers it hidden (macro type 0): the Function Wizard lists
/// no function of the unloaded project.
#[test]
fn unloading_unregisters_each_function_and_hides_and_deletes_its_name() {
    let host = host(&[("Udfs", UDFS)], Run::Vm3);
    let mut excel = Excel::default();
    let mut registrations = Registrations::default();
    for text in ["CALCVBA.RUN", "CALCVBA.STATUS"] {
        registrations.push(excel.register(Some(text), true), text);
    }
    let mut registrar = Registrar::default();
    for function in host.functions() {
        let (id, _) = registrar
            .register(function, |_| {
                Some(excel.register(Some(&function.name), true))
            })
            .unwrap();
        registrations.push(id, &function.name);
    }
    assert_eq!(registrations.len(), host.functions().len() + 2);
    assert_eq!(excel.listed().len(), registrations.len());
    let left = registrations.unregister(|call| excel.call(call));
    assert!(left.is_empty());
    assert!(excel.registered.is_empty(), "{:?}", excel.registered);
    assert!(excel.listed().is_empty(), "listed: {:?}", excel.listed());
    assert_eq!(
        excel.calls[..6],
        [
            "Hide(\"CALCVBA.RUN\")",
            "Id(1.0)",
            "Name(\"CALCVBA.RUN\")",
            "Hide(\"CALCVBA.STATUS\")",
            "Id(2.0)",
            "Name(\"CALCVBA.STATUS\")"
        ]
    );
}

/// cvr1 12:19 finding 14 (dc-5450l): `xlfUnregister` and `xlfSetName` answer TRUE when they
/// take a registration back and FALSE (or `#VALUE!`) when they do not (Microsoft, xlfUnregister
/// (Form 1) and xlfSetName return values). The registrations Excel did not take back are what
/// the unload has left, to report and to try again; one Excel would not hide is taken back all
/// the same.
#[test]
fn unloading_keeps_the_registrations_excel_did_not_take_back() {
    let mut registrations = Registrations::default();
    for (id, text) in [
        (1.0, "CALCVBA.RUN"),
        (2.0, "CALCVBA.STATUS"),
        (3.0, "Twice"),
    ] {
        registrations.push(id, text);
    }
    let mut calls = Vec::new();
    let left = registrations.unregister(|call| {
        calls.push(format!("{call:?}"));
        // Excel refuses to hide one name, to delete another and to unregister another id.
        !matches!(
            call,
            Unregister::Hide("CALCVBA.RUN")
                | Unregister::Name("CALCVBA.STATUS")
                | Unregister::Id(3.0)
        )
    });
    assert_eq!(calls.len(), 9, "every call is still made: {calls:?}");
    assert_eq!(
        left.names().collect::<Vec<_>>(),
        ["CALCVBA.STATUS", "Twice"]
    );
    let all_taken = registrations.unregister(|_| true);
    assert!(all_taken.is_empty());
}

/// cvr1 12:19 finding 14, rvf6 W3: registered as `CALCVBA.PROBE`, the width probe left that
/// name defined and in the Function Wizard, though Excel answered TRUE to its deletion.
/// Registered with no function text it defines no name (Microsoft, xlfRegister (Form 1):
/// without one "the function is not available in the Function Wizard"), and unregistering its
/// id takes it back.
#[test]
fn the_width_probe_leaves_no_name() {
    let mut excel = Excel::default();
    let shared = std::cell::RefCell::new(&mut excel);
    let (registrar, left) = Registrar::negotiate_with_probe(
        |types| (types.len() <= 255).then(|| shared.borrow_mut().register(None, false)),
        |call| shared.borrow_mut().call(call),
    );
    assert_eq!(registrar.arguments(), 254);
    assert!(left.is_empty());
    assert_eq!(excel.calls, ["Id(1.0)"]);
    assert!(excel.registered.is_empty());
    assert!(excel.names.is_empty());
}

/// cvr1 12:19 finding 14: a width probe Excel registered and did not take back is reported,
/// not taken as a clean negotiation: the probes left over are returned with the width, for the
/// status text and for the unload to try again. The width Excel took still counts.
#[test]
fn a_probe_excel_did_not_take_back_is_left_over_with_the_width() {
    let (registrar, mut left) =
        Registrar::negotiate_with_probe(|types| (types.len() <= 255).then_some(7.0), |_| false);
    assert_eq!(registrar.arguments(), 254);
    assert_eq!(left.len(), 1);
    assert_eq!(left.names().count(), 0);
    let mut calls = Vec::new();
    left = left.unregister(|call| {
        calls.push(format!("{call:?}"));
        true
    });
    assert_eq!(calls, ["Id(7.0)"], "the unload tries again");
    assert!(left.is_empty());
    let (registrar, left) =
        Registrar::negotiate_with_probe(|types| (types.len() <= 17).then_some(7.0), |_| true);
    assert_eq!(registrar.arguments(), 16);
    assert!(left.is_empty());
}

/// The probe has no function text, and Excel may refuse a width with one that it takes without:
/// a function refused at 255 arguments (a type text of 256 characters, which Excel 16.0.20625
/// refused, X6) is tried with 254, and so is every later one once that is taken.
#[test]
fn a_function_refused_at_the_probes_width_is_tried_with_254_arguments() {
    let host = host(&[("Udfs", UDFS)], Run::Vm3);
    let (mut registrar, _) = Registrar::negotiate_with_probe(|_| Some(1.0), |_| true);
    assert_eq!(registrar.arguments(), 255);
    let mut tried = Vec::new();
    for function in host.functions() {
        let registered = registrar.register(function, |types| {
            tried.push(types.len() - 1);
            (types.len() <= 255).then_some(2.0)
        });
        assert_eq!(registered, Some((2.0, 254)), "{}", function.name);
    }
    assert_eq!(tried[..3], [255, 254, 254]);
    assert_eq!(registrar.arguments(), 254);
}

/// A function `xlfRegister` refuses at the negotiated width (not for its arguments: vbe2 X6's
/// F001, a cell reference) is not registered and leaves the others alone; a function with more
/// parameters before a `ParamArray` than that width is tried with its parameters.
#[test]
fn a_function_excel_refuses_is_not_registered_and_leaves_the_others_alone() {
    let host = host(&[("Udfs", UDFS)], Run::Vm3);
    let mut registrar = Registrar::default();
    let mut widths = Vec::new();
    let refused = registrar.register(&host.functions()[0], |types| {
        widths.push(types.len() - 1);
        None
    });
    assert_eq!(refused, None);
    assert_eq!(widths, [255, 254]);
    assert_eq!(registrar.arguments(), 255);
    let greet = registrar.register(&host.functions()[1], |types| {
        (types.len() <= 256).then_some(2.0)
    });
    assert_eq!(greet, Some((2.0, 255)));
    let mut narrow = Registrar::negotiate(|_| false);
    assert_eq!(narrow.arguments(), 0);
    let mut widths = Vec::new();
    let twice = narrow.register(&host.functions()[0], |types| {
        widths.push(types.len() - 1);
        Some(3.0)
    });
    assert_eq!(twice, Some((3.0, 1)));
    assert_eq!(widths, [1]);
}

/// `=Total(1, 2, ..., 40)`: Excel passes the 40 values and `xltypeMissing` for the rest of
/// the 255; the ParamArray gets the 40. `=Twice(1, 2)` is `#VALUE!`.
#[test]
fn a_paramarray_takes_every_argument_the_formula_passes() {
    let host = host(&[("Udfs", UDFS)], Run::Vm3);
    let mut args: Vec<XlValue> = (1..=40).map(|n| XlValue::Num(f64::from(n))).collect();
    args.resize(calcvba_excel::udf::MAX_ARGUMENTS, XlValue::Missing);
    assert_eq!(call(&host, "Total", &args), XlValue::Num(820.0));
    let mut args = vec![XlValue::Num(1.0), XlValue::Num(2.0)];
    args.resize(calcvba_excel::udf::MAX_ARGUMENTS, XlValue::Missing);
    assert_eq!(call(&host, "Twice", &args), XlValue::Err(XLERR_VALUE));
}

/// `xlfRegister` takes at most 255 characters of argument names: a longer list is cut after
/// the last whole name that fits (only Excel's Function Arguments dialog shows them).
#[test]
fn argument_names_past_255_characters_are_cut_after_a_whole_name() {
    let names: Vec<String> = (0..30).map(|i| format!("parameter_{i:02}")).collect();
    let source = format!(
        "Attribute VB_Name = \"Wide\"\r\nPublic Function Wide({}) As Long\r\nWide = 1\r\nEnd Function\r\n",
        names
            .iter()
            .map(|name| format!("Optional {name} As Variant"))
            .collect::<Vec<_>>()
            .join(", ")
    );
    let host = host(&[("Wide", &source)], Run::Vm3);
    let text = host.functions()[0].argument_text();
    // 19 names of 12 characters and their commas: 246 characters; a 20th would make 259.
    assert_eq!(text, names[..19].join(","));
    assert_eq!(text.len(), 246);
}

/// Writes `App.basproj` (project VBAProject, module AppCode: `Quarter`) referencing
/// `Lib.basproj` (project MathLib, module LibCode: `Half`) into `dir`.
pub fn write_app_and_lib(dir: &std::path::Path) {
    let write = |name: &str, text: &str| std::fs::write(dir.join(name), text).unwrap();
    write(
        "Lib.bas",
        "Attribute VB_Name = \"LibCode\"\r\nPublic Function Half(ByVal x As Double) As Double\r\n    Half = x / 2\r\nEnd Function\r\n",
    );
    write(
        "Lib.basproj",
        "<Project><PropertyGroup><ProjectName>MathLib</ProjectName><OutputType>Library</OutputType></PropertyGroup><ItemGroup><Module Include=\"Lib.bas\"/></ItemGroup></Project>",
    );
    write(
        "App.bas",
        "Attribute VB_Name = \"AppCode\"\r\nPublic Function Quarter(ByVal x As Double) As Double\r\n    Quarter = Half(Half(x))\r\nEnd Function\r\n",
    );
    write(
        "App.basproj",
        "<Project><PropertyGroup><ProjectName>VBAProject</ProjectName><OutputType>Library</OutputType></PropertyGroup><ItemGroup><ProjectReference Include=\"Lib.basproj\"/><Module Include=\"App.bas\"/></ItemGroup></Project>",
    );
}

/// A project that references another VBA project (bd-jctdw) on VM3, the JIT and under the
/// debugger: its own public functions are the worksheet functions, and they call into the
/// referenced project.
#[test]
fn a_project_that_references_another_runs_its_worksheet_functions() {
    let dir = std::env::temp_dir().join(format!("calcvba-excel-refs-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    write_app_and_lib(&dir);
    let load = |run| {
        UdfHost::load_file(
            &dir.join("App.basproj"),
            Arc::new(calcvba_symbol::CatalogTypeLibResolver),
            None,
            run,
        )
    };
    let loaded = [load(Run::Vm3), load(Run::Jit), load(Run::Debugging)];
    let _ = std::fs::remove_dir_all(&dir);
    for loaded in loaded {
        let (host, _) = loaded.unwrap();
        let names: Vec<&str> = host.functions().iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["Quarter"]);
        assert_eq!(
            call(&host, "Quarter", &[XlValue::Num(10.0)]),
            XlValue::Num(2.5)
        );
    }
}
