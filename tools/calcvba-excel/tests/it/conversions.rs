//! Worksheet arguments and results as Excel converts them for a VBA worksheet function: xll1 X2
//! (vbe2, Excel 16.0.20625, 2026-12-09) entered the same probe as VBA (`P_` names) and through
//! the XLL (`X_` names, this file's `ConvProbeX.bas`); every expected value here is the VBA
//! column. Cell reference arguments are not here: VBA gets a Range (bd-ucdvc).

use calcvba_excel::udf::{Run, UdfHost};
use calcvba_excel::xloper::{XLERR_NA, XLERR_NUM, XLERR_VALUE, XlValue};

use crate::udf_calls::{call, host};

const PROBE: &str = include_str!("ConvProbeX.bas");

fn probe() -> UdfHost {
    host(&[("ConvProbeX", PROBE)], Run::Vm3)
}

/// X2's inputs A2:A10: 5 | abc | TRUE | (empty) | =NA() | '4 | 2.5 | -1 | 3000000000.
fn inputs() -> [XlValue; 9] {
    [
        XlValue::Num(5.0),
        XlValue::text("abc"),
        XlValue::Bool(true),
        XlValue::Nil,
        XlValue::Err(XLERR_NA),
        XlValue::text("4"),
        XlValue::Num(2.5),
        XlValue::Num(-1.0),
        XlValue::Num(3_000_000_000.0),
    ]
}

fn check(host: &UdfHost, function: &str, expected: [XlValue; 9]) {
    let mut wrong = Vec::new();
    for (input, expected) in inputs().iter().zip(expected) {
        let got = call(host, function, std::slice::from_ref(input));
        if got != expected {
            wrong.push(format!(
                "{function}({input:?}) = {got:?}, Excel {expected:?}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_double_parameter_takes_what_vba_takes() {
    let host = probe();
    let value = XlValue::Err(XLERR_VALUE);
    check(
        &host,
        "X_Double",
        [
            XlValue::Num(5.0),
            value.clone(),
            XlValue::Num(-1.0),
            XlValue::Num(0.0),
            value,
            XlValue::Num(4.0),
            XlValue::Num(2.5),
            XlValue::Num(-1.0),
            XlValue::Num(3e9),
        ],
    );
}

/// X2: an error value is `#VALUE!` for a String parameter (the XLL gave "Error 2042").
#[test]
fn a_string_parameter_takes_what_vba_takes() {
    let host = probe();
    let value = XlValue::Err(XLERR_VALUE);
    check(
        &host,
        "X_String",
        [
            XlValue::text("5"),
            XlValue::text("abc"),
            XlValue::text("True"),
            XlValue::text(""),
            value,
            XlValue::text("4"),
            XlValue::text("2.5"),
            XlValue::text("-1"),
            XlValue::text("3000000000"),
        ],
    );
}

/// X2: a number is True unless 0 for a Boolean parameter (the XLL gave `#VALUE!`).
#[test]
fn a_boolean_parameter_takes_what_vba_takes() {
    let host = probe();
    let value = XlValue::Err(XLERR_VALUE);
    check(
        &host,
        "X_Bool",
        [
            XlValue::Bool(true),
            value.clone(),
            XlValue::Bool(true),
            XlValue::Bool(false),
            value,
            XlValue::Bool(true),
            XlValue::Bool(true),
            XlValue::Bool(true),
            XlValue::Bool(true),
        ],
    );
}

/// X2: a number rounds to even for a Long parameter, and one past its range is `#NUM!` (the
/// XLL gave `#VALUE!` for every number).
#[test]
fn a_long_parameter_takes_what_vba_takes() {
    let host = probe();
    let value = XlValue::Err(XLERR_VALUE);
    check(
        &host,
        "X_Long",
        [
            XlValue::Num(5.0),
            value.clone(),
            XlValue::Num(-1.0),
            XlValue::Num(0.0),
            value,
            XlValue::Num(4.0),
            XlValue::Num(2.0),
            XlValue::Num(-1.0),
            XlValue::Err(XLERR_NUM),
        ],
    );
}

fn row(values: &[f64]) -> XlValue {
    XlValue::Multi {
        rows: 1,
        columns: values.len() as u32,
        values: values.iter().map(|&n| XlValue::Num(n)).collect(),
    }
}

/// X2: `{1,2,3}` reaches VBA as a one-dimensional array, `{1;2;3}` as a column of a
/// two-dimensional one.
#[test]
fn an_array_argument_of_one_row_is_one_dimensional() {
    let host = probe();
    assert_eq!(
        call(&host, "X_Kind", &[row(&[1.0, 2.0, 3.0])]),
        XlValue::text("Variant()(1 To 3)")
    );
    let column = XlValue::Multi {
        rows: 3,
        columns: 1,
        values: vec![XlValue::Num(1.0), XlValue::Num(2.0), XlValue::Num(3.0)],
    };
    assert_eq!(
        call(&host, "X_Kind", &[column]),
        XlValue::text("Variant()(1 To 3, 1 To 1)")
    );
    assert_eq!(call(&host, "X_Kind", &[]), XlValue::text("Missing"));
    for (args, count) in [
        (
            vec![XlValue::Num(1.0), XlValue::Num(2.0), XlValue::Num(3.0)],
            3.0,
        ),
        (vec![], 0.0),
        (
            vec![XlValue::Num(1.0), XlValue::Missing, XlValue::Num(3.0)],
            3.0,
        ),
    ] {
        assert_eq!(call(&host, "X_Count", &args), XlValue::Num(count));
    }
}

/// X2: `=P_Return(k)` for k = 1..15, each the value Excel showed for VBA. A Null result is 0
/// as Empty is (the XLL gave `#VALUE!`), and an array holding an array is `#VALUE!` (the XLL
/// spilled `{1, #VALUE!}`).
#[test]
fn results_are_what_excel_makes_of_vbas() {
    let host = probe();
    let value = XlValue::Err(XLERR_VALUE);
    let expected = [
        XlValue::Nil,
        XlValue::Nil,
        XlValue::Num(46365.0),
        XlValue::Num(1.2345),
        value.clone(),
        value.clone(),
        XlValue::Multi {
            rows: 1,
            columns: 3,
            values: vec![XlValue::Num(1.0), XlValue::text("b"), XlValue::Bool(true)],
        },
        XlValue::Multi {
            rows: 2,
            columns: 3,
            values: vec![
                XlValue::Num(1.0),
                XlValue::Nil,
                XlValue::Nil,
                XlValue::Nil,
                XlValue::Nil,
                XlValue::text("z"),
            ],
        },
        XlValue::Err(XLERR_NA),
        value.clone(),
        value.clone(),
        XlValue::Num(1.5),
        XlValue::text(""),
        value,
        XlValue::Num(7.0),
    ];
    let mut wrong = Vec::new();
    for (k, expected) in (1..=15).zip(expected) {
        // As a number (X2's first table) and as text (its second: "k").
        for arg in [XlValue::Num(f64::from(k)), XlValue::text(&k.to_string())] {
            let got = call(&host, "X_Return", std::slice::from_ref(&arg));
            if got != expected {
                wrong.push(format!("X_Return({arg:?}) = {got:?}, Excel {expected:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
