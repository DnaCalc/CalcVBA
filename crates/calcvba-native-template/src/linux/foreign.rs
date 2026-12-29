//! Individual System V Declare calls on the image's owning thread.
use calcvba_com::windows_ffi_bridge::{
    FfiReturnType, LibraryFault, OwnedLibrary, PreparedNativeCall, get_proc_address,
};
use std::{
    ffi::{CStr, c_void},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    ptr,
};

const BYREF: u32 = 0x10000;

struct Import {
    call: PreparedNativeCall,
    _library: OwnedLibrary,
    by_ref: Vec<bool>,
}

fn scalar(kind: u32) -> Result<FfiReturnType, i32> {
    Ok(match kind {
        0 => FfiReturnType::Void,
        2 => FfiReturnType::Integer,
        3 => FfiReturnType::Long,
        4 => FfiReturnType::Single,
        5 | 7 => FfiReturnType::Double,
        6 | 20 => FfiReturnType::LongLong,
        11 => FfiReturnType::Boolean,
        17 => FfiReturnType::Byte,
        _ => return Err(13),
    })
}

/// The folders of this built library or program, and of the program that loaded it.
fn own_directories() -> Vec<PathBuf> {
    let mut info = libc::Dl_info {
        dli_fname: ptr::null(),
        dli_fbase: ptr::null_mut(),
        dli_sname: ptr::null(),
        dli_saddr: ptr::null_mut(),
    };
    // SAFETY: the address is this module's own code; dladdr only fills `info`.
    let found = unsafe { libc::dladdr(own_directories as *const c_void, &mut info) };
    let module = (found != 0 && !info.dli_fname.is_null()).then(|| {
        // SAFETY: the loader keeps this module's NUL-terminated name while it is loaded.
        let name = unsafe { CStr::from_ptr(info.dli_fname) };
        PathBuf::from(std::ffi::OsStr::from_bytes(name.to_bytes()))
    });
    let mut directories = Vec::new();
    for path in module.into_iter().chain(std::env::current_exe()) {
        if let Some(directory) = path.parent().map(Path::to_path_buf)
            && !directories.contains(&directory)
        {
            directories.push(directory);
        }
    }
    directories
}

/// Beside this module, else wherever the system looks.
fn load(name: &str) -> Result<OwnedLibrary, i32> {
    OwnedLibrary::load_declared(name, &own_directories()).or_else(|fault| match fault {
        LibraryFault::Unloadable(_) => Err(48),
        LibraryFault::Missing => OwnedLibrary::load(name).map_err(|_| 53),
    })
}

impl Import {
    unsafe fn prepare(metadata: *const u32) -> Result<Self, i32> {
        // SAFETY: the immutable offsets, count and signatures are embedded by the compiler.
        unsafe {
            let count = metadata.add(1).read() as usize;
            if count > 32 || metadata.add(4).read() != 0 {
                return Err(13);
            }
            let name_at = |index: usize| {
                let offset = metadata.add(index).read() as usize;
                CStr::from_ptr(metadata.cast::<u8>().add(offset).cast()).to_str()
            };
            let mut by_ref = Vec::with_capacity(count);
            let mut types = Vec::with_capacity(count);
            for index in 0..count {
                let flags = metadata.add(5 + index * 2).read();
                let ty = scalar(flags & 0xffff)?;
                let is_ref = flags & BYREF != 0;
                by_ref.push(is_ref);
                types.push(if is_ref { FfiReturnType::LongPtr } else { ty });
            }
            let result = scalar(metadata.read())?;
            let library = load(name_at(2).map_err(|_| 53)?)?;
            let address = get_proc_address(library.handle(), name_at(3).map_err(|_| 453)?)
                .map_err(|_| 453)?;
            Ok(Self {
                call: PreparedNativeCall::new(address, &types, result),
                _library: library,
                by_ref,
            })
        }
    }
}

/// # Safety
/// The compiler supplies retained metadata, private two-word state,
/// invocation-local argument cells, and aligned result storage.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_declare(
    state: *mut usize,
    metadata: *const u32,
    cells: *const *mut u8,
    out: *mut u8,
) -> i32 {
    let mut error = super::thread::last_error();
    let status = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: each call borrows its own live cells and the retained plan.
        unsafe {
            if state.read() == 0 {
                state.write(Box::into_raw(Box::new(Import::prepare(metadata)?)) as usize);
            }
            let import = &*(state.read() as *const Import);
            let mut indirect = [ptr::null_mut::<u8>(); 32];
            let mut arguments = [ptr::null_mut::<c_void>(); 32];
            for (index, &by_ref) in import.by_ref.iter().enumerate() {
                let cell = cells.add(index).read();
                arguments[index] = if by_ref {
                    indirect[index] = cell;
                    (&mut indirect[index] as *mut *mut u8).cast()
                } else {
                    cell.cast()
                };
            }
            super::thread::set_last_error(error);
            error = import
                .call
                .invoke_cells(&mut arguments[..import.by_ref.len()], out.cast());
        }
        Ok::<_, i32>(())
    }));
    super::thread::set_last_error(error);
    match status {
        Ok(Ok(())) => 0,
        Ok(Err(code)) => code,
        Err(_) => 7,
    }
}

/// # Safety
/// The calling image owns the import and accepts shutdown on its owning thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_declare_clear(state: *mut usize) -> i32 {
    super::values::boundary(|| {
        // SAFETY: recover exactly the allocation retained by this call site.
        unsafe {
            let import = state.replace(0);
            state.add(1).write(0);
            if import != 0 {
                drop(Box::from_raw(import as *mut Import));
            }
        }
        Ok(())
    })
}

/// # Safety
/// The compiler supplies a scalar result and an initialized destination, or null
/// when the caller discards the result.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cvb_declare_result(
    dst: *mut u8,
    src: *const u8,
    to: u32,
    from: u32,
    _descriptor: *const u32,
) -> i32 {
    if dst.is_null() {
        return 0;
    }
    // SAFETY: forwards the initialized scalar cell contract to the Linux value helper.
    unsafe { super::values::cvb_value_copy(dst, src, to, from) }
}
