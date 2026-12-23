//! The VBA error number of a failed COM call, from its `HRESULT` and `EXCEPINFO` codes. The
//! mapping has no platform call in it: every platform that calls an `IDispatch` uses it.

/// Map a raw COM dispatch HRESULT to the VBA `Err.Number` the runtime should
/// surface (the non-`EXCEPINFO` path).
///
/// This is the canonical OLE Automation mapping VBA itself applies when an
/// `IDispatch::Invoke` returns a `DISP_E_*`/`E_*` failure that carries no
/// raised-exception `EXCEPINFO`:
///
/// | HRESULT                          | scode        | VBA Err.Number |
/// |----------------------------------|--------------|----------------|
/// | `DISP_E_UNKNOWNNAME`             | `0x80020006` | 438            |
/// | `DISP_E_MEMBERNOTFOUND`          | `0x80020003` | 438            |
/// | `DISP_E_BADPARAMCOUNT`           | `0x8002000E` | 450            |
/// | `DISP_E_NOTACOLLECTION`          | `0x80020011` | 451            |
/// | `DISP_E_PARAMNOTFOUND`           | `0x80020004` | 449            |
/// | `DISP_E_TYPEMISMATCH`            | `0x80020005` | 13             |
/// | `DISP_E_BADVARTYPE`              | `0x80020008` | 13             |
/// | `DISP_E_OVERFLOW`                | `0x8002000A` | 6              |
/// | `DISP_E_BADINDEX`               | `0x8002000B` | 9              |
/// | `DISP_E_DIVBYZERO`              | `0x80020012` | 11             |
/// | `E_NOINTERFACE`                  | `0x80004002` | 430            |
/// | FACILITY_CONTROL (`0x800Axxxx`)  | —            | `scode & 0xFFFF` |
/// | (anything else / none)           | —            | 5              |
///
/// A FACILITY_CONTROL automation HRESULT encodes the VBA number in its low word
/// (e.g. `0x800A0C84` → `0x0C84` = 3204, `0x800A01C9` → `0x01C9` = 457), which
/// is why an `EXCEPINFO`-less server error still surfaces its real number.
///
/// Excel 16.0.20625 (dc-jp0gj, dc-z44a0), on a late-bound `Scripting.Dictionary`: an argument
/// missing (`d.Add "onlyKey"`), one too many and a `Let` of a read-only property are all 450,
/// and `d.Keys(0)`, an index into a result that is no object, is 451.
pub fn map_com_hresult_vba_number(hresult: Option<u32>) -> i32 {
    let Some(hr) = hresult else {
        return 5;
    };
    match hr {
        0x8002_0006 | 0x8002_0003 => 438, // DISP_E_UNKNOWNNAME / DISP_E_MEMBERNOTFOUND
        0x8002_000E => 450,               // DISP_E_BADPARAMCOUNT
        0x8002_0011 => 451,               // DISP_E_NOTACOLLECTION
        0x8002_0004 => 449,               // DISP_E_PARAMNOTFOUND
        0x8002_0005 | 0x8002_0008 => 13,  // DISP_E_TYPEMISMATCH / DISP_E_BADVARTYPE
        0x8002_000A => 6,                 // DISP_E_OVERFLOW
        0x8002_000B => 9,                 // DISP_E_BADINDEX (subscript out of range)
        0x8002_0012 => 11,                // DISP_E_DIVBYZERO
        0x8000_4002 => 430,               // E_NOINTERFACE
        _ => automation_scode_to_vba_number(hr),
    }
}

/// Derive the VBA `Err.Number` a COM dispatch failure should surface from its
/// raw `(hr, scode, wcode)` codes — the single source of truth shared by
/// `ComInvokeFailure::vba_error_number` and the message-recovered HAL fault
/// path (`com_dispatch_adapter_fault`, which only has the rendered codes).
///
/// Mirrors the OLE Automation contract: an `EXCEPINFO`-bearing failure carries
/// the VBA number directly (`wCode` when nonzero, otherwise derived from
/// `scode`); a plain `DISP_E_*`/`E_*` HRESULT maps through the canonical
/// automation table. A `None`/zero `scode`/`wcode` falls through to the bare
/// HRESULT mapping.
pub fn vba_number_from_dispatch_codes(
    hr: Option<u32>,
    scode: Option<i32>,
    wcode: Option<u16>,
) -> i32 {
    if let Some(wcode) = wcode
        && wcode != 0
    {
        return i32::from(wcode);
    }
    if let Some(scode) = scode
        && scode != 0
    {
        // An EXCEPINFO scode is itself an HRESULT/SCODE: route it through the
        // full automation table (DISP_E_* + FACILITY_CONTROL), not just the
        // FACILITY_CONTROL low-word rule, so e.g. `DISP_E_BADINDEX`
        // (0x8002000B → subscript-out-of-range 9) surfaces correctly.
        return map_com_hresult_vba_number(Some(scode as u32));
    }
    map_com_hresult_vba_number(hr)
}

/// Derive the VBA `Err.Number` from an SCODE/HRESULT, honoring the
/// FACILITY_CONTROL automation convention (`0x800Axxxx` carries the VBA number
/// in its low 16 bits). Any other code that is not a recognized FACILITY_CONTROL
/// automation HRESULT falls back to 5 ("invalid procedure call or argument").
pub(crate) fn automation_scode_to_vba_number(scode: u32) -> i32 {
    // FACILITY_CONTROL automation HRESULTs are 0x800A0000..=0x800AFFFF: the low
    // word is the literal VBA Err.Number the server raised.
    if (0x800A_0000..=0x800A_FFFF).contains(&scode) {
        return (scode & 0xFFFF) as i32;
    }
    5
}
