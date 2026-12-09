//! `^` of two Doubles.

/// `base ^ exponent`. Excel VBA's `^` gives the answers of Windows' own C runtime (`pow` in
/// ucrtbase.dll, all 2,000 of the atlas's pow-shape), so on Windows this asks that DLL
/// whichever C library CalcVBA is linked with: MinGW's `pow` is an ulp from Excel on 62
/// typed-shape rows (vbe2's wfx1 W1b).
pub fn pow(base: f64, exponent: f64) -> f64 {
    #[cfg(all(target_os = "windows", not(miri)))]
    if let Some(pow) = ucrt_pow() {
        // SAFETY: the C runtime's `double pow(double, double)` takes any two values.
        return unsafe { pow(base, exponent) };
    }
    base.powf(exponent)
}

#[cfg(all(target_os = "windows", not(miri)))]
type Pow = unsafe extern "C" fn(f64, f64) -> f64;

#[cfg(all(target_os = "windows", not(miri)))]
fn ucrt_pow() -> Option<Pow> {
    use windows_sys::Win32::System::LibraryLoader::{
        GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
    };
    static POW: std::sync::OnceLock<Option<Pow>> = std::sync::OnceLock::new();
    *POW.get_or_init(|| {
        // SAFETY: both names are null-terminated, and the module is never freed.
        let function = unsafe {
            let module = LoadLibraryExW(
                windows_sys::w!("ucrtbase.dll"),
                std::ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            );
            if module.is_null() {
                return None;
            }
            GetProcAddress(module, windows_sys::s!("pow"))
        };
        // SAFETY: the export is documented as `double pow(double, double)`.
        function.map(|function| unsafe {
            std::mem::transmute::<unsafe extern "system" fn() -> isize, Pow>(function)
        })
    })
}

#[cfg(test)]
mod tests {
    /// Excel VBA (pow-shape.1382 and .1743, where glibc is an ulp off, and typed-shape.4757,
    /// where MinGW is).
    #[cfg(target_os = "windows")]
    #[test]
    fn pow_answers_as_excel_vba_on_windows() {
        for (base, exponent, want) in [
            (6.233_400_000_000_000_5, 3.0, 0x406e_466a_49dd_fa68),
            (-15.91, 7.0, 0xc1ae_c2d5_1bd7_692f),
            (2.5, 2.5, 0x4023_c3a4_edfa_9759),
        ] {
            assert_eq!(
                super::pow(base, exponent).to_bits(),
                want,
                "{base} ^ {exponent}"
            );
        }
    }
}
