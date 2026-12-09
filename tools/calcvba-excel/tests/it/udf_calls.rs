//! A project's worksheet functions called with worksheet values, as Excel's recalculation calls
//! them through the XLL.

use std::sync::Arc;

use calcvba_excel::udf::{Run, UdfHost};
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

fn call(host: &UdfHost, name: &str, args: &[XlValue]) -> XlValue {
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
