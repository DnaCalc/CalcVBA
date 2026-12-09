//! bd-ucdvc: Excel passes a VBA worksheet function a Range for a cell or range reference
//! (`=F(A1)` with `Function F(x)` gives TypeName(x) "Range"; xll1 X2, vbe2). The XLL registers
//! a Variant or object parameter as `U` (values, arrays and references), reads the reference
//! Excel passes, and its host turns it into Excel's Range before the call.

use calcvba_excel::udf::{Registrar, Run, UdfHost};
use calcvba_excel::xloper::{
    XLERR_VALUE, XLTYPE_REF, XLTYPE_SREF, XlArea, XlReference, XlValue, Xloper12,
};
use calcvba_runtime::object_ref::ObjectRefExt as _;
use calcvba_runtime::{ObjectRef, Variant};
use std::sync::Arc;

use crate::udf_calls::{call, host};

const REFS: &str = "Attribute VB_Name = \"Refs\"\r\n\
Public Function Twice(ByVal x As Double) As Double\r\n\
    Twice = x * 2\r\n\
End Function\r\n\
\r\n\
Public Function IsRef(v As Variant) As Boolean\r\n\
    IsRef = IsObject(v)\r\n\
End Function\r\n\
\r\n\
Public Function Untyped(v) As Boolean\r\n\
    Untyped = IsObject(v)\r\n\
End Function\r\n\
\r\n\
Public Function HasObject(r As Object) As Boolean\r\n\
    HasObject = Not r Is Nothing\r\n\
End Function\r\n\
\r\n\
Public Function Objects(ParamArray xs() As Variant) As Long\r\n\
    Dim v As Variant\r\n\
    For Each v In xs\r\n\
        If IsObject(v) Then Objects = Objects + 1\r\n\
    Next\r\n\
End Function\r\n\
\r\n\
Public Function Label(ByVal s As String, Optional v As Variant) As String\r\n\
    Label = s\r\n\
End Function\r\n";

fn area(rows: (u32, u32), columns: (u32, u32)) -> XlArea {
    XlArea {
        first_row: rows.0,
        last_row: rows.1,
        first_column: columns.0,
        last_column: columns.1,
    }
}

fn reference(areas: Vec<XlArea>) -> XlValue {
    XlValue::Reference(XlReference {
        sheet_id: None,
        sheet: Some("[Book1]Sheet1".into()),
        areas,
    })
}

/// A Variant (declared or not) or object parameter is registered `U`, so Excel passes it a
/// reference as it passes a VBA function one; a parameter of a value type stays `Q` (Excel
/// passes the value); the arguments past the last parameter, a `ParamArray`'s, are `U`.
#[test]
fn variant_and_object_parameters_are_registered_to_take_references() {
    let host = host(&[("Refs", REFS)], Run::Vm3);
    let mut registrar = Registrar::negotiate(|types| types.len() <= 7);
    assert_eq!(registrar.arguments(), 6);
    let texts: Vec<(String, String)> = host
        .functions()
        .iter()
        .map(|function| {
            let mut text = String::new();
            registrar.register(function, |types| {
                text = types.to_string();
                Some(1.0)
            });
            (function.name.clone(), text)
        })
        .collect();
    let expected = [
        ("Twice", "QQUUUUU"),
        ("IsRef", "QUUUUUU"),
        ("Untyped", "QUUUUUU"),
        ("HasObject", "QUUUUUU"),
        ("Objects", "QUUUUUU"),
        ("Label", "QQUUUUU"),
    ];
    assert_eq!(
        texts,
        expected.map(|(name, text)| (name.to_string(), text.to_string()))
    );
}

/// A parameter declared `As Range` (Excel's library referenced, as a workbook's project has it)
/// is an object parameter: registered `U`, so `Function F(r As Range)` gets the reference.
#[test]
fn a_range_parameter_is_registered_to_take_a_reference() {
    let dir = std::env::temp_dir().join(format!("calcvba-excel-range-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("RangeProbe.bas"),
        "Attribute VB_Name = \"RangeProbe\"\r\n\
Public Function Addr(r As Range, ByVal n As Long) As String\r\n\
    Addr = r.Address\r\n\
End Function\r\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("RangeProbe.basproj"),
        "<Project>\r\n\
  <PropertyGroup><ProjectName>VBAProject</ProjectName><OutputType>Library</OutputType></PropertyGroup>\r\n\
  <ItemGroup>\r\n\
    <Module Include=\"RangeProbe.bas\"/>\r\n\
    <COMReference Include=\"Excel\"><Guid>{00020813-0000-0000-C000-000000000046}</Guid><VersionMajor>1</VersionMajor><VersionMinor>9</VersionMinor><Lcid>0</Lcid></COMReference>\r\n\
  </ItemGroup>\r\n\
</Project>\r\n",
    )
    .unwrap();
    let (host, _) = UdfHost::load_file(
        &dir.join("RangeProbe.basproj"),
        Arc::new(calcvba_symbol::CatalogTypeLibResolver),
        None,
        Run::Vm3,
    )
    .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let mut registrar = Registrar::negotiate(|types| types.len() <= 4);
    let mut text = String::new();
    registrar.register(&host.functions()[0], |types| {
        text = types.to_string();
        Some(1.0)
    });
    assert_eq!(text, "QUQU");
}

/// The areas of an `xltypeSRef` (one area of the calling sheet) and an `xltypeRef` (areas of
/// the sheet its id names), as xlcall.h lays them out: `sref` a WORD count and an XLREF12 of
/// four 32-bit row and column numbers; `mref` an XLMREF12 pointer (a WORD count, then the
/// XLREF12s) and the sheet id.
#[test]
fn a_reference_argument_reads_as_its_sheet_and_areas() {
    let mut sref = Xloper12 {
        val: [0; 3],
        xltype: XLTYPE_SREF,
    };
    // count 1; rows 1..2, columns 0..1 (A2:B3).
    let mut bytes = [0u8; 24];
    bytes[0..2].copy_from_slice(&1u16.to_le_bytes());
    for (i, value) in [1i32, 2, 0, 1].iter().enumerate() {
        bytes[4 + 4 * i..8 + 4 * i].copy_from_slice(&value.to_le_bytes());
    }
    for (i, word) in sref.val.iter_mut().enumerate() {
        *word = u64::from_le_bytes(bytes[8 * i..8 * i + 8].try_into().unwrap());
    }
    // SAFETY: a plain reference value.
    let read = unsafe { XlValue::read(&sref) };
    assert_eq!(
        read,
        XlValue::Reference(XlReference {
            sheet_id: None,
            sheet: None,
            areas: vec![area((1, 2), (0, 1))],
        })
    );

    // Two areas, A1 and C3:D4, of sheet id 0x1234.
    let mut mref = [0u32; 1 + 4 * 2];
    mref[0] = 2;
    mref[1..5].copy_from_slice(&[0, 0, 0, 0]);
    mref[5..9].copy_from_slice(&[2, 3, 2, 3]);
    let oper = Xloper12 {
        val: [mref.as_ptr() as u64, 0x1234, 0],
        xltype: XLTYPE_REF,
    };
    // SAFETY: an XLMREF12 the test owns.
    let read = unsafe { XlValue::read(&oper) };
    assert_eq!(
        read,
        XlValue::Reference(XlReference {
            sheet_id: Some(0x1234),
            sheet: None,
            areas: vec![area((0, 0), (0, 0)), area((2, 3), (2, 3))],
        })
    );
}

/// What the host asks Excel's object model for: the workbook and sheet of `[Book]Sheet` (a
/// sheet name holds no `]`, a workbook name may) and the areas as an absolute A1 address.
#[test]
fn a_reference_names_its_workbook_sheet_and_address() {
    let cases = [
        (vec![area((0, 0), (0, 0))], "$A$1"),
        (vec![area((1, 2), (0, 1))], "$A$2:$B$3"),
        (
            vec![area((9, 1_048_575), (26, 16_383))],
            "$AA$10:$XFD$1048576",
        ),
        (
            vec![area((0, 0), (0, 0)), area((2, 3), (2, 3))],
            "$A$1,$C$3:$D$4",
        ),
    ];
    for (areas, address) in cases {
        let XlValue::Reference(reference) = reference(areas) else {
            unreachable!()
        };
        assert_eq!(reference.address(), address);
    }
    let named = |sheet: &str| XlReference {
        sheet_id: None,
        sheet: Some(sheet.into()),
        areas: vec![],
    };
    assert_eq!(
        named("[Book1.xlsx]Sheet1").workbook_and_sheet(),
        Some(("Book1.xlsx", "Sheet1"))
    );
    assert_eq!(
        named("[My [1] Book.xlsm]Data 2").workbook_and_sheet(),
        Some(("My [1] Book.xlsm", "Data 2"))
    );
    assert_eq!(named("Sheet1").workbook_and_sheet(), None);
}

/// A reference reaches a Variant parameter (declared or not), an object parameter and a
/// `ParamArray` as the object the host makes of it (Excel's Range); a value given to an object
/// parameter is `#VALUE!` without a call, as VBA's type mismatch is; with no host to make the
/// Range the call is `#VALUE!`.
#[test]
fn a_reference_argument_reaches_vba_as_the_hosts_object() {
    let host = host(&[("Refs", REFS)], Run::Vm3);
    let a1 = || reference(vec![area((0, 0), (0, 0))]);
    assert_eq!(call(&host, "IsRef", &[a1()]), XlValue::Err(XLERR_VALUE));
    host.set_references(Box::new(|reference: &XlReference| {
        assert_eq!(reference.address(), "$A$1");
        Some(Variant::from_object_ref(ObjectRef::from_compat_identity(7)))
    }));
    assert_eq!(call(&host, "IsRef", &[a1()]), XlValue::Bool(true));
    assert_eq!(call(&host, "Untyped", &[a1()]), XlValue::Bool(true));
    assert_eq!(call(&host, "HasObject", &[a1()]), XlValue::Bool(true));
    assert_eq!(
        call(&host, "Objects", &[a1(), XlValue::Num(1.0), a1()]),
        XlValue::Num(2.0)
    );
    assert_eq!(
        call(&host, "IsRef", &[XlValue::Num(1.0)]),
        XlValue::Bool(false)
    );
    assert_eq!(
        call(&host, "HasObject", &[XlValue::Num(1.0)]),
        XlValue::Err(XLERR_VALUE)
    );
}
