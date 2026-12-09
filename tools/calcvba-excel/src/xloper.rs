//! `XLOPER12`, the value of Excel's C API (xlcall.h, Excel 2007 and later, x64 layout), and the
//! worksheet values ([`XlValue`]) the XLL's worksheet functions exchange with Excel: read from
//! the arguments Excel passes, and written into the results Excel frees through
//! `xlAutoFree12` (`xlbitDLLFree`). The layout is plain data, so this is portable and tested
//! off Windows.

use calcvba_runtime::coerce::coerce_to;
use calcvba_runtime::safe_array::{SafeArray, SafeArrayBound};
use calcvba_runtime::{VarType, Variant};

pub const XLTYPE_NUM: u32 = 0x0001;
pub const XLTYPE_STR: u32 = 0x0002;
pub const XLTYPE_BOOL: u32 = 0x0004;
pub const XLTYPE_REF: u32 = 0x0008;
pub const XLTYPE_ERR: u32 = 0x0010;
pub const XLTYPE_FLOW: u32 = 0x0020;
pub const XLTYPE_MULTI: u32 = 0x0040;
pub const XLTYPE_MISSING: u32 = 0x0080;
pub const XLTYPE_NIL: u32 = 0x0100;
pub const XLTYPE_SREF: u32 = 0x0400;
pub const XLTYPE_INT: u32 = 0x0800;
/// Excel owns the value's memory: the add-in gives it back with `xlFree`.
pub const XLBIT_XL_FREE: u32 = 0x1000;
/// The add-in owns the value's memory: Excel gives it back through `xlAutoFree12`.
pub const XLBIT_DLL_FREE: u32 = 0x4000;
/// The type bits without the ownership bits.
const TYPE_MASK: u32 = 0x0FFF;

/// xlcall.h's worksheet error codes (`xlerrNull` ... `xlerrGettingData`).
pub const XLERR_NULL: i32 = 0;
pub const XLERR_DIV0: i32 = 7;
pub const XLERR_VALUE: i32 = 15;
pub const XLERR_REF: i32 = 23;
pub const XLERR_NAME: i32 = 29;
pub const XLERR_NUM: i32 = 36;
pub const XLERR_NA: i32 = 42;
pub const XLERR_GETTING_DATA: i32 = 43;

const XL_ERRORS: [i32; 8] = [
    XLERR_NULL,
    XLERR_DIV0,
    XLERR_VALUE,
    XLERR_REF,
    XLERR_NAME,
    XLERR_NUM,
    XLERR_NA,
    XLERR_GETTING_DATA,
];

/// VBA's `CVErr` number for a worksheet error is 2000 plus its C API code (`xlErrNA` is 2042).
const CVERR_BASE: i32 = 2000;

/// The longest string a cell holds, in UTF-16 units.
pub const MAX_STRING: usize = 32767;

/// `XLOPER12`: a 24-byte value union and its type tag.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Xloper12 {
    pub val: [u64; 3],
    pub xltype: u32,
}

impl Xloper12 {
    pub const fn nil() -> Self {
        Self {
            val: [0; 3],
            xltype: XLTYPE_NIL,
        }
    }

    pub const fn number(value: f64) -> Self {
        Self {
            val: [value.to_bits(), 0, 0],
            xltype: XLTYPE_NUM,
        }
    }

    pub const fn error(code: i32) -> Self {
        Self {
            val: [code as u32 as u64, 0, 0],
            xltype: XLTYPE_ERR,
        }
    }

    /// The type without the ownership bits.
    pub fn kind(&self) -> u32 {
        self.xltype & TYPE_MASK
    }
}

/// A worksheet value as an XLL exchanges it.
#[derive(Debug, Clone, PartialEq)]
pub enum XlValue {
    Num(f64),
    /// UTF-16 units, as a cell holds them.
    Str(Vec<u16>),
    Bool(bool),
    /// A C API error code (`XLERR_*`).
    Err(i32),
    /// An omitted argument.
    Missing,
    /// An empty cell.
    Nil,
    /// An array, row by row as Excel lays it out.
    Multi {
        rows: u32,
        columns: u32,
        values: Vec<XlValue>,
    },
    /// A reference (`xltypeRef`/`xltypeSRef`) a function registered with value arguments does
    /// not get; the XLL turns one into a value before the call.
    Reference,
}

impl XlValue {
    pub fn text(text: &str) -> Self {
        Self::Str(text.encode_utf16().collect())
    }

    /// The value of a live `XLOPER12` Excel passed.
    ///
    /// # Safety
    /// `oper` is null (read as an omitted argument) or a live `XLOPER12`: a string points at a
    /// length-prefixed UTF-16 buffer, an array at `rows * columns` live values.
    pub unsafe fn read(oper: *const Xloper12) -> Self {
        if oper.is_null() {
            return Self::Missing;
        }
        // SAFETY: a live XLOPER12, per the caller; its tag says which union member is live.
        let oper = unsafe { &*oper };
        match oper.kind() {
            XLTYPE_NUM => Self::Num(f64::from_bits(oper.val[0])),
            XLTYPE_INT => Self::Num(f64::from(oper.val[0] as u32 as i32)),
            XLTYPE_BOOL => Self::Bool(oper.val[0] as u32 != 0),
            XLTYPE_ERR => Self::Err(oper.val[0] as u32 as i32),
            XLTYPE_MISSING => Self::Missing,
            XLTYPE_NIL => Self::Nil,
            XLTYPE_STR => {
                let text = oper.val[0] as *const u16;
                if text.is_null() {
                    return Self::Str(Vec::new());
                }
                // SAFETY: a counted UTF-16 string: the first unit is the length.
                unsafe {
                    let len = usize::from(*text);
                    Self::Str(std::slice::from_raw_parts(text.add(1), len).to_vec())
                }
            }
            XLTYPE_MULTI => {
                let items = oper.val[0] as *const Xloper12;
                let rows = oper.val[1] as u32;
                let columns = (oper.val[1] >> 32) as u32;
                let count = rows as usize * columns as usize;
                if items.is_null() || count == 0 {
                    return Self::Err(XLERR_VALUE);
                }
                let values = (0..count)
                    // SAFETY: `rows * columns` live values, per the caller.
                    .map(|index| unsafe { Self::read(items.add(index)) })
                    .collect();
                Self::Multi {
                    rows,
                    columns,
                    values,
                }
            }
            XLTYPE_REF | XLTYPE_SREF => Self::Reference,
            _ => Self::Err(XLERR_VALUE),
        }
    }

    /// The Variant VBA gets for this worksheet value: a number is a Double, an error value
    /// `CVErr(2000 + code)`, an empty cell Empty, an omitted argument Missing, an array a
    /// Variant array based at 1: one-dimensional for one row, else two-dimensional (xll1 X2:
    /// `{1,2,3}` is `(1 To 3)`, `{1;2;3}` `(1 To 3, 1 To 1)`).
    pub fn to_variant(&self) -> Variant {
        match self {
            Self::Num(value) => Variant::from_f64(*value),
            Self::Str(units) => Variant::from_utf16_units(units),
            Self::Bool(value) => Variant::from_bool(*value),
            Self::Err(code) => Variant::from_error_code(CVERR_BASE + code),
            Self::Missing => Variant::from_scode(DISP_E_PARAMNOTFOUND),
            Self::Nil => Variant::empty(),
            Self::Multi {
                rows,
                columns,
                values,
            } => {
                if *rows == 1 {
                    return Variant::from_safearray(SafeArray::from_variants_nd(
                        vec![SafeArrayBound {
                            count: *columns,
                            lower: 1,
                        }],
                        values.iter().map(Self::to_variant).collect(),
                    ));
                }
                // Variant arrays store the first dimension (rows) fastest.
                let mut stored = Vec::with_capacity(values.len());
                for column in 0..*columns as usize {
                    for row in 0..*rows as usize {
                        stored.push(values[row * *columns as usize + column].to_variant());
                    }
                }
                Variant::from_safearray(SafeArray::from_variants_nd(
                    vec![
                        SafeArrayBound {
                            count: *rows,
                            lower: 1,
                        },
                        SafeArrayBound {
                            count: *columns,
                            lower: 1,
                        },
                    ],
                    stored,
                ))
            }
            Self::Reference => Variant::from_error_code(CVERR_BASE + XLERR_VALUE),
        }
    }

    /// The worksheet value of a worksheet function's result: numbers, dates and Currency are
    /// numbers, `CVErr(2000 + code)` that worksheet error, Empty and Null an empty value (0 in
    /// the cell; xll1 X2), an array of one or two dimensions an array (one dimension is one
    /// row). What a cell cannot hold is `#VALUE!`, and so is an array holding an array (X2:
    /// `Array(1, Array(2, 3))`).
    pub fn from_result(value: &Variant) -> Self {
        Self::from_variant(value, true)
    }

    fn from_variant(value: &Variant, top: bool) -> Self {
        match value.vtype() {
            VarType::Empty => Self::Nil,
            VarType::Null if top => Self::Nil,
            VarType::Boolean => Self::Bool(value.as_bool().unwrap_or(false)),
            VarType::String => {
                let units = value
                    .as_bstr()
                    .map(|text| text.to_utf16_units())
                    .unwrap_or_default();
                if units.len() > MAX_STRING {
                    Self::Err(XLERR_VALUE)
                } else {
                    Self::Str(units)
                }
            }
            VarType::Error => match value.as_error_code() {
                Some(code) if XL_ERRORS.contains(&(code - CVERR_BASE)) => {
                    Self::Err(code - CVERR_BASE)
                }
                _ => Self::Err(XLERR_VALUE),
            },
            VarType::Integer
            | VarType::Long
            | VarType::Single
            | VarType::Double
            | VarType::Currency
            | VarType::Date
            | VarType::Decimal
            | VarType::SignedByte
            | VarType::Byte
            | VarType::UnsignedInteger
            | VarType::UnsignedLong
            | VarType::LongLong
            | VarType::UnsignedLongLong
            | VarType::Int
            | VarType::UnsignedInt => {
                let number = if value.vtype() == VarType::Date {
                    value.as_date_f64()
                } else {
                    coerce_to(value, VarType::Double)
                        .ok()
                        .and_then(|number| number.as_f64())
                };
                match number {
                    Some(number) if number.is_finite() => Self::Num(number),
                    _ => Self::Err(XLERR_NUM),
                }
            }
            _ if top && value.holds_array() => Self::from_array(value),
            _ => Self::Err(XLERR_VALUE),
        }
    }

    fn from_array(value: &Variant) -> Self {
        let Some((bounds, len)) = value.safearray_bounds_len() else {
            return Self::Err(XLERR_VALUE);
        };
        let (rows, columns) = match bounds.as_slice() {
            [only] => (1, only.count),
            [rows, columns] => (rows.count, columns.count),
            _ => return Self::Err(XLERR_VALUE),
        };
        if len == 0 || rows as usize * columns as usize != len {
            return Self::Err(XLERR_VALUE);
        }
        let mut values = vec![Self::Nil; len];
        for index in 0..len {
            // Stored first dimension fastest: element `index` is row `index % rows`.
            let (row, column) = (index % rows as usize, index / rows as usize);
            let element = match value.safearray_element(index) {
                Some(Ok(element)) if element.holds_array() => return Self::Err(XLERR_VALUE),
                Some(Ok(element)) => Self::from_variant(&element, false),
                _ => Self::Err(XLERR_VALUE),
            };
            values[row * columns as usize + column] = element;
        }
        Self::Multi {
            rows,
            columns,
            values,
        }
    }

    /// An `XLOPER12` that owns its memory (strings and arrays) with `xlbitDLLFree` set: Excel
    /// copies it and gives it back through `xlAutoFree12`, which calls [`free_result`].
    pub fn into_result(self) -> *mut Xloper12 {
        let mut oper = self.into_oper();
        oper.xltype |= XLBIT_DLL_FREE;
        Box::into_raw(Box::new(oper))
    }

    /// The value as an `XLOPER12` whose strings and arrays it owns (no ownership bits).
    fn into_oper(self) -> Xloper12 {
        match self {
            Self::Num(value) => Xloper12::number(value),
            Self::Bool(value) => Xloper12 {
                val: [u64::from(value), 0, 0],
                xltype: XLTYPE_BOOL,
            },
            Self::Err(code) => Xloper12::error(code),
            Self::Missing | Self::Nil => Xloper12::nil(),
            Self::Reference => Xloper12::error(XLERR_VALUE),
            Self::Str(units) => {
                let len = units.len().min(MAX_STRING);
                let mut buffer = Vec::with_capacity(len + 1);
                buffer.push(len as u16);
                buffer.extend_from_slice(&units[..len]);
                let buffer = Box::into_raw(buffer.into_boxed_slice()).cast::<u16>();
                Xloper12 {
                    val: [buffer as u64, 0, 0],
                    xltype: XLTYPE_STR,
                }
            }
            Self::Multi {
                rows,
                columns,
                values,
            } => {
                let items: Box<[Xloper12]> = values.into_iter().map(Self::into_oper).collect();
                let items = Box::into_raw(items).cast::<Xloper12>();
                Xloper12 {
                    val: [
                        items as u64,
                        u64::from(rows) | (u64::from(columns) << 32),
                        0,
                    ],
                    xltype: XLTYPE_MULTI,
                }
            }
        }
    }
}

/// `DISP_E_PARAMNOTFOUND`: the SCODE an omitted argument's Variant holds (`IsMissing`).
const DISP_E_PARAMNOTFOUND: i32 = 0x8002_0004_u32 as i32;

/// Frees a value [`XlValue::into_result`] made.
///
/// # Safety
/// `oper` came from [`XlValue::into_result`] and is freed once.
pub unsafe fn free_result(oper: *mut Xloper12) {
    if oper.is_null() {
        return;
    }
    // SAFETY: the box `into_result` leaked, per the caller.
    let oper = unsafe { Box::from_raw(oper) };
    // SAFETY: the memory `into_oper` gave the value.
    unsafe { free_contents(&oper) };
}

/// Frees what `into_oper` allocated for `oper`.
///
/// # Safety
/// `oper` was made by `into_oper` and its contents are freed once.
unsafe fn free_contents(oper: &Xloper12) {
    match oper.kind() {
        XLTYPE_STR => {
            let buffer = oper.val[0] as *mut u16;
            if !buffer.is_null() {
                // SAFETY: a boxed slice of the count plus that many units.
                unsafe {
                    let len = usize::from(*buffer) + 1;
                    drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(
                        buffer, len,
                    )));
                }
            }
        }
        XLTYPE_MULTI => {
            let items = oper.val[0] as *mut Xloper12;
            let count = (oper.val[1] as u32) as usize * ((oper.val[1] >> 32) as u32) as usize;
            if !items.is_null() {
                // SAFETY: a boxed slice of `rows * columns` values, each freed once here.
                unsafe {
                    let items = Box::from_raw(std::ptr::slice_from_raw_parts_mut(items, count));
                    for item in items.iter() {
                        free_contents(item);
                    }
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip(value: XlValue) -> XlValue {
        let oper = value.into_result();
        // SAFETY: a value this module made, read and then freed once.
        unsafe {
            assert_ne!((*oper).xltype & XLBIT_DLL_FREE, 0);
            let read = XlValue::read(oper);
            free_result(oper);
            read
        }
    }

    #[test]
    fn results_read_back_as_written() {
        for value in [
            XlValue::Num(2.5),
            XlValue::text("abc"),
            XlValue::Str(Vec::new()),
            XlValue::Bool(true),
            XlValue::Err(XLERR_NA),
            XlValue::Nil,
            XlValue::Multi {
                rows: 2,
                columns: 2,
                values: vec![
                    XlValue::Num(1.0),
                    XlValue::text("b"),
                    XlValue::Bool(false),
                    XlValue::Err(XLERR_DIV0),
                ],
            },
        ] {
            assert_eq!(roundtrip(value.clone()), value);
        }
    }

    #[test]
    fn a_null_argument_reads_as_omitted_and_an_int_as_a_number() {
        // SAFETY: a null argument is read as omitted.
        assert_eq!(unsafe { XlValue::read(std::ptr::null()) }, XlValue::Missing);
        let int = Xloper12 {
            val: [(-3i32) as u32 as u64, 0, 0],
            xltype: XLTYPE_INT,
        };
        // SAFETY: a live XLOPER12 with no pointers.
        assert_eq!(unsafe { XlValue::read(&int) }, XlValue::Num(-3.0));
    }

    #[test]
    fn worksheet_values_reach_vba_as_its_variants() {
        assert_eq!(XlValue::Num(5.0).to_variant().as_f64(), Some(5.0));
        assert_eq!(XlValue::Bool(true).to_variant().as_bool(), Some(true));
        assert_eq!(
            XlValue::Err(XLERR_NA).to_variant().as_error_code(),
            Some(2042)
        );
        assert_eq!(XlValue::Nil.to_variant().vtype(), VarType::Empty);
        assert_eq!(
            XlValue::Missing.to_variant().as_scode(),
            Some(DISP_E_PARAMNOTFOUND)
        );
        let array = XlValue::Multi {
            rows: 2,
            columns: 3,
            values: (1..=6).map(|n| XlValue::Num(f64::from(n))).collect(),
        }
        .to_variant();
        let (bounds, len) = array.safearray_bounds_len().unwrap();
        assert_eq!(len, 6);
        assert_eq!(
            bounds
                .iter()
                .map(|b| (b.lower, b.count))
                .collect::<Vec<_>>(),
            [(1, 2), (1, 3)]
        );
        // a(2, 1) is the second row's first value, stored second.
        assert_eq!(
            array.safearray_element(1).unwrap().unwrap().as_f64(),
            Some(4.0)
        );
        // And back as a result: the same rows and columns.
        assert_eq!(
            XlValue::from_result(&array),
            XlValue::Multi {
                rows: 2,
                columns: 3,
                values: (1..=6).map(|n| XlValue::Num(f64::from(n))).collect(),
            }
        );
    }

    #[test]
    fn results_a_cell_cannot_hold_are_value_errors() {
        assert_eq!(
            XlValue::from_result(&Variant::from_error_code(2007)),
            XlValue::Err(XLERR_DIV0)
        );
        assert_eq!(
            XlValue::from_result(&Variant::from_error_code(5)),
            XlValue::Err(XLERR_VALUE)
        );
        assert_eq!(
            XlValue::from_result(&Variant::from_i32(7)),
            XlValue::Num(7.0)
        );
        assert_eq!(
            XlValue::from_result(&Variant::from_currency_scaled_i64(12_345)),
            XlValue::Num(1.2345)
        );
        let long = "x".repeat(MAX_STRING + 1);
        assert_eq!(
            XlValue::from_result(&Variant::from_string(long.as_str())),
            XlValue::Err(XLERR_VALUE)
        );
        // A one-dimensional array is one row.
        let row = Variant::from_safearray(SafeArray::from_variants(vec![
            Variant::from_f64(1.0),
            Variant::from_f64(2.0),
        ]));
        assert_eq!(
            XlValue::from_result(&row),
            XlValue::Multi {
                rows: 1,
                columns: 2,
                values: vec![XlValue::Num(1.0), XlValue::Num(2.0)],
            }
        );
    }
}
