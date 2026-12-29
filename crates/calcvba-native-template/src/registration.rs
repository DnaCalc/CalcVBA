//! `/regserver` and `/unregserver`: the current user's registry entries that let COM find
//! this program. They need no administrator rights and touch no other user's classes.
use calcvba_rt_abi::native_export::{NativeComClass, NativeComServer};
use std::{ffi::c_void, path::Path, ptr};
use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
    System::{
        Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize, SYS_WIN64},
        Ole::{LoadTypeLibEx, REGKIND_NONE, RegisterTypeLibForUser, UnRegisterTypeLibForUser},
        Registry::{
            HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteTreeW, RegGetValueW, RegSetKeyValueW,
        },
    },
};

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

fn key(path: &str) -> Vec<u16> {
    wide(&format!("Software\\Classes\\{path}"))
}

fn braced(guid: &str) -> String {
    format!("{{{}}}", guid.trim_matches(['{', '}']))
}

/// The default value of a key of this user's, `None` when there is none.
fn read(path: &str) -> Result<Option<String>, String> {
    let name = key(path);
    let mut bytes = 0;
    // SAFETY: the names are NUL-terminated and the buffer has the size the first call gives.
    unsafe {
        let mut get = |data: *mut c_void, bytes: &mut u32| {
            RegGetValueW(
                HKEY_CURRENT_USER,
                name.as_ptr(),
                ptr::null(),
                RRF_RT_REG_SZ,
                ptr::null_mut(),
                data,
                bytes,
            )
        };
        match get(ptr::null_mut(), &mut bytes) {
            ERROR_SUCCESS => {}
            ERROR_FILE_NOT_FOUND => return Ok(None),
            status => return Err(format!("cannot read {path}: error {status}")),
        }
        let mut units = vec![0_u16; bytes.div_ceil(2) as usize];
        let status = get(units.as_mut_ptr().cast(), &mut bytes);
        if status != ERROR_SUCCESS {
            return Err(format!("cannot read {path}: error {status}"));
        }
        let end = units.iter().position(|&unit| unit == 0);
        units.truncate(end.unwrap_or(units.len()));
        Ok(Some(String::from_utf16_lossy(&units)))
    }
}

fn write(path: &str, text: &str) -> Result<(), String> {
    let value = wide(text);
    // SAFETY: the name and the value are NUL-terminated and live through the call.
    let status = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            key(path).as_ptr(),
            ptr::null(),
            REG_SZ,
            value.as_ptr().cast(),
            (value.len() * 2) as u32,
        )
    };
    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(format!("cannot write {path}: error {status}"))
    }
}

fn delete(path: &str) -> Result<(), String> {
    // SAFETY: the name is NUL-terminated and never empty below Software\Classes.
    let status = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, key(path).as_ptr()) };
    if matches!(status, ERROR_SUCCESS | ERROR_FILE_NOT_FOUND) {
        Ok(())
    } else {
        Err(format!("cannot remove {path}: error {status}"))
    }
}

fn prog_id_owner(class: &NativeComClass) -> Result<Option<String>, String> {
    read(&format!("{}\\CLSID", class.prog_id))
}

/// Registers every class and the type library for the current user. A name that belongs to
/// another program is left alone, and then nothing at all is written.
pub(super) fn register(executable: &Path, server: &NativeComServer) -> Result<(), String> {
    for class in &server.classes {
        let clsid = braced(&class.clsid);
        if let Some(owner) = prog_id_owner(class)?
            && !owner.eq_ignore_ascii_case(&clsid)
        {
            return Err(format!(
                "{} is registered already, as class {owner} of another program",
                class.prog_id
            ));
        }
    }
    let library = wide(&executable.with_extension("tlb").to_string_lossy());
    // SAFETY: this thread's apartment is open for the calls, and the library that
    // LoadTypeLibEx retains is released once.
    unsafe {
        CoInitializeEx(ptr::null(), COINIT_APARTMENTTHREADED as u32);
        let mut loaded = ptr::null_mut();
        let mut status = LoadTypeLibEx(library.as_ptr(), REGKIND_NONE, &mut loaded);
        if status >= 0 {
            status = RegisterTypeLibForUser(loaded, library.as_ptr(), ptr::null());
            super::server::release_raw(loaded);
        }
        CoUninitialize();
        if status < 0 {
            return Err(format!("cannot register the type library: {status:#x}"));
        }
    }
    for class in &server.classes {
        let clsid = braced(&class.clsid);
        let base = format!("CLSID\\{clsid}");
        write(&base, &class.prog_id)?;
        write(&format!("{base}\\ProgID"), &class.prog_id)?;
        write(&format!("{base}\\TypeLib"), &braced(&server.libid))?;
        write(
            &format!("{base}\\LocalServer32"),
            &format!("\"{}\"", executable.display()),
        )?;
        write(&class.prog_id, &class.prog_id)?;
        write(&format!("{}\\CLSID", class.prog_id), &clsid)?;
        println!("Registered {} for the current user", class.prog_id);
    }
    Ok(())
}

/// Removes what [`register`] wrote for this program. Classes that another copy registered
/// since stay, and with them the type library.
pub(super) fn unregister(executable: &Path, server: &NativeComServer) -> Result<(), String> {
    let own = format!("\"{}\"", executable.display());
    let mut others = false;
    for class in &server.classes {
        let clsid = braced(&class.clsid);
        let base = format!("CLSID\\{clsid}");
        let program = read(&format!("{base}\\LocalServer32"))?;
        match &program {
            Some(program) if !program.eq_ignore_ascii_case(&own) => {
                println!("{} belongs to {program} and stays", class.prog_id);
                others = true;
                continue;
            }
            _ => delete(&base)?,
        }
        if prog_id_owner(class)?.is_some_and(|owner| owner.eq_ignore_ascii_case(&clsid)) {
            delete(&class.prog_id)?;
        }
        if program.is_some() {
            println!("Removed {} for the current user", class.prog_id);
        } else {
            println!("{} was not registered", class.prog_id);
        }
    }
    if !others {
        let libid = super::server::guid(&server.libid)?;
        // SAFETY: the identity is a plain value. A library that is not registered is no error
        // here: there is nothing left to remove.
        unsafe {
            UnRegisterTypeLibForUser(
                &libid,
                server.version_major,
                server.version_minor,
                0,
                SYS_WIN64,
            );
        }
    }
    Ok(())
}
