#![cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
//! A compiled in-process COM server (`OutputType=ComLibrary`) on Linux, used the way an
//! in-process COM client uses one: `DllGetClassObject`, `IClassFactory::CreateInstance`, the
//! dual interface's vtable and `IDispatch`. There is no system COM here: the shared object
//! is the whole server.
use calcvba_build::{
    ComInvokeKind, ComServerDescriptor, NativeLibraryBuildOptions, build_native_com_library,
};
use calcvba_com::windows_ffi_bridge::{OwnedLibrary, get_proc_address};
use calcvba_engine::{Engine, HostConfig};
use calcvba_runtime::{Variant, bstr::BStr};
use std::{ffi::c_void, path::PathBuf, ptr};

const E_NOINTERFACE: i32 = 0x8000_4002u32 as i32;
const E_WRONG_THREAD: i32 = 0x8001_010Eu32 as i32;
const CLASS_E_NOAGGREGATION: i32 = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: i32 = 0x8004_0111u32 as i32;
const DISP_E_MEMBERNOTFOUND: i32 = 0x8002_0003u32 as i32;
const DISP_E_UNKNOWNNAME: i32 = 0x8002_0006u32 as i32;
const DISP_E_EXCEPTION: i32 = 0x8002_0009u32 as i32;
const DISP_E_BADPARAMCOUNT: i32 = 0x8002_000Eu32 as i32;
const METHOD: u16 = 1;
const GET: u16 = 2;
const PUT: u16 = 4;
const VT_I4: u16 = 3;
const VT_DISPATCH: u16 = 9;
const VT_VARIANT: u16 = 12;
const VT_BYREF: u16 = 0x4000;

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

fn guid(text: &str) -> Guid {
    let digits: String = text.chars().filter(char::is_ascii_hexdigit).collect();
    let value = u128::from_str_radix(&digits, 16).unwrap();
    Guid {
        data1: (value >> 96) as u32,
        data2: (value >> 80) as u16,
        data3: (value >> 64) as u16,
        data4: (value as u64).to_be_bytes(),
    }
}

const IID_IUNKNOWN: &str = "00000000-0000-0000-C000-000000000046";
const IID_ICLASSFACTORY: &str = "00000001-0000-0000-C000-000000000046";
const IID_IDISPATCH: &str = "00020400-0000-0000-C000-000000000046";

/// One `VARIANTARG`.
#[repr(C, align(8))]
#[derive(Clone, Copy)]
struct Arg([u8; 24]);

impl Arg {
    /// A by-value argument; [`Arg::take`] gets it back.
    fn value(value: Variant) -> Self {
        assert_eq!(size_of::<Variant>(), 24);
        // SAFETY: a Variant is the 24-byte Automation VARIANT.
        unsafe { std::mem::transmute::<Variant, Self>(value) }
    }
    /// `VT_BYREF | vt` over the caller's storage.
    fn by_ref<T>(vt: u16, target: &mut T) -> Self {
        let mut bytes = [0u8; 24];
        bytes[..2].copy_from_slice(&(VT_BYREF | vt).to_le_bytes());
        bytes[8..16].copy_from_slice(&(ptr::from_mut(target) as usize).to_le_bytes());
        Self(bytes)
    }
    /// An object argument: the VARIANTARG holds its own reference, which [`Arg::take`] frees.
    fn object(object: *mut c_void) -> Self {
        // SAFETY: slot 1 of every COM interface is AddRef.
        unsafe {
            std::mem::transmute::<usize, extern "C" fn(*mut c_void) -> u32>(slot(object, 1))(
                object,
            );
        }
        let mut bytes = [0u8; 24];
        bytes[..2].copy_from_slice(&VT_DISPATCH.to_le_bytes());
        bytes[8..16].copy_from_slice(&(object as usize).to_le_bytes());
        Self(bytes)
    }
    fn take(self) -> Option<Variant> {
        let vt = u16::from_le_bytes([self.0[0], self.0[1]]);
        // SAFETY: a by-value argument made by `Arg::value`, taken once.
        (vt & VT_BYREF == 0).then(|| unsafe { std::mem::transmute::<Self, Variant>(self) })
    }
}

#[repr(C)]
struct DispParams {
    arguments: *mut Arg,
    named: *const i32,
    count: u32,
    named_count: u32,
}

#[repr(C)]
struct ExcepInfo {
    code: u16,
    reserved: u16,
    source: *mut u16,
    description: *mut u16,
    help_file: *mut u16,
    help_context: u32,
    reserved_pointer: *mut c_void,
    deferred_fill_in: *mut c_void,
    scode: i32,
}

#[derive(Debug, PartialEq)]
struct Failure {
    status: i32,
    scode: i32,
    source: String,
    description: String,
    argument: u32,
}

/// The vtable entry `index` of a COM interface pointer.
unsafe fn slot(object: *mut c_void, index: usize) -> usize {
    // SAFETY: a live COM interface pointer starts with its vtable pointer.
    unsafe { (*object.cast::<*const usize>()).add(index).read() }
}

unsafe fn release(object: *mut c_void) -> u32 {
    // SAFETY: slot 2 of every COM interface is Release.
    unsafe {
        std::mem::transmute::<usize, extern "C" fn(*mut c_void) -> u32>(slot(object, 2))(object)
    }
}

struct Server {
    library: OwnedLibrary,
    descriptor: ComServerDescriptor,
}

impl Server {
    fn export(&self, name: &str) -> usize {
        get_proc_address(self.library.handle(), name).unwrap()
    }
    fn class_object(&self, clsid: &Guid, iid: &Guid) -> Result<*mut c_void, i32> {
        let mut out = ptr::null_mut();
        // SAFETY: the library's DllGetClassObject has the COM signature.
        let status = unsafe {
            std::mem::transmute::<
                usize,
                extern "C" fn(*const Guid, *const Guid, *mut *mut c_void) -> i32,
            >(self.export("DllGetClassObject"))(clsid, iid, &mut out)
        };
        if status == 0 { Ok(out) } else { Err(status) }
    }
    fn can_unload(&self) -> i32 {
        // SAFETY: the library's DllCanUnloadNow takes nothing.
        unsafe {
            std::mem::transmute::<usize, extern "C" fn() -> i32>(self.export("DllCanUnloadNow"))()
        }
    }
    fn clsid(&self, class: &str) -> Guid {
        guid(
            &self
                .descriptor
                .classes
                .iter()
                .find(|c| c.class_name == class)
                .unwrap()
                .clsid,
        )
    }
    /// The dual-interface slot of a member of `class`.
    fn member(&self, class: &str, name: &str, kind: ComInvokeKind) -> usize {
        let class = self
            .descriptor
            .classes
            .iter()
            .find(|c| c.class_name == class)
            .unwrap();
        class
            .members
            .iter()
            .find(|m| m.name.eq_ignore_ascii_case(name) && m.invoke_kind == kind)
            .unwrap()
            .vtable_slot
            .unwrap() as usize
    }
    fn create(&self, class: &str, iid: &Guid) -> Result<*mut c_void, i32> {
        self.create_in(class, iid, ptr::null_mut())
    }
    /// `CreateInstance` with an aggregating `outer`.
    fn create_in(&self, class: &str, iid: &Guid, outer: *mut c_void) -> Result<*mut c_void, i32> {
        let factory = self.class_object(&self.clsid(class), &guid(IID_ICLASSFACTORY))?;
        let mut out = ptr::null_mut();
        // SAFETY: slot 3 of IClassFactory is CreateInstance.
        let status = unsafe {
            let create = std::mem::transmute::<
                usize,
                extern "C" fn(*mut c_void, *mut c_void, *const Guid, *mut *mut c_void) -> i32,
            >(slot(factory, 3));
            let status = create(factory, outer, iid, &mut out);
            assert_eq!(release(factory), 0);
            status
        };
        if status == 0 { Ok(out) } else { Err(status) }
    }
    fn free_bstr(&self, text: *mut u16) -> String {
        if text.is_null() {
            return String::new();
        }
        // SAFETY: a BSTR the library allocated: its byte length precedes the text.
        unsafe {
            let len = text.cast::<u32>().sub(1).read() as usize / 2;
            let value = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
            std::mem::transmute::<usize, extern "C" fn(*mut u16)>(self.export("CalcVbaFreeBstr"))(
                text,
            );
            value
        }
    }
    fn dispid(&self, object: *mut c_void, names: &[&str]) -> (i32, Vec<i32>) {
        let wide: Vec<Vec<u16>> = names
            .iter()
            .map(|name| name.encode_utf16().chain(Some(0)).collect())
            .collect();
        let pointers: Vec<*const u16> = wide.iter().map(|name| name.as_ptr()).collect();
        let mut ids = vec![0; names.len()];
        // SAFETY: slot 5 of IDispatch is GetIDsOfNames.
        let status = unsafe {
            std::mem::transmute::<
                usize,
                extern "C" fn(
                    *mut c_void,
                    *const Guid,
                    *const *const u16,
                    u32,
                    u32,
                    *mut i32,
                ) -> i32,
            >(slot(object, 5))(
                object,
                &guid("00000000-0000-0000-0000-000000000000"),
                pointers.as_ptr(),
                names.len() as u32,
                0,
                ids.as_mut_ptr(),
            )
        };
        (status, ids)
    }
    /// `IDispatch::Invoke` of `name`. `arguments` are in call order; `named` gives the DISPID
    /// of each of the last `named.len()` of them.
    fn invoke(
        &self,
        object: *mut c_void,
        name: &str,
        flags: u16,
        arguments: Vec<Arg>,
        named: &[i32],
    ) -> Result<Variant, Failure> {
        let (status, ids) = self.dispid(object, &[name]);
        assert_eq!(status, 0, "{name}");
        self.invoke_id(object, ids[0], flags, arguments, named)
    }
    fn invoke_id(
        &self,
        object: *mut c_void,
        dispid: i32,
        flags: u16,
        arguments: Vec<Arg>,
        named: &[i32],
    ) -> Result<Variant, Failure> {
        // DISPPARAMS holds the arguments last first, the named ones at the front.
        let mut reversed: Vec<Arg> = arguments.into_iter().rev().collect();
        let named: Vec<i32> = named.iter().rev().copied().collect();
        let mut params = DispParams {
            arguments: reversed.as_mut_ptr(),
            named: named.as_ptr(),
            count: reversed.len() as u32,
            named_count: named.len() as u32,
        };
        let mut result = Variant::empty();
        let mut exception = ExcepInfo {
            code: 0,
            reserved: 0,
            source: ptr::null_mut(),
            description: ptr::null_mut(),
            help_file: ptr::null_mut(),
            help_context: 0,
            reserved_pointer: ptr::null_mut(),
            deferred_fill_in: ptr::null_mut(),
            scode: 0,
        };
        let mut argument = u32::MAX;
        // SAFETY: slot 6 of IDispatch is Invoke.
        let status = unsafe {
            std::mem::transmute::<
                usize,
                extern "C" fn(
                    *mut c_void,
                    i32,
                    *const Guid,
                    u32,
                    u16,
                    *mut DispParams,
                    *mut Variant,
                    *mut ExcepInfo,
                    *mut u32,
                ) -> i32,
            >(slot(object, 6))(
                object,
                dispid,
                &guid("00000000-0000-0000-0000-000000000000"),
                0,
                flags,
                &mut params,
                &mut result,
                &mut exception,
                &mut argument,
            )
        };
        for argument in reversed {
            drop(argument.take());
        }
        if status == 0 {
            Ok(result)
        } else {
            drop(self.free_bstr(exception.help_file));
            Err(Failure {
                status,
                scode: exception.scode,
                source: self.free_bstr(exception.source),
                description: self.free_bstr(exception.description),
                argument,
            })
        }
    }
}

/// The interface pointer an object result holds; the Variant keeps its reference.
fn pointer(value: &Variant) -> *mut c_void {
    assert_eq!(value.core().raw_vt(), VT_DISPATCH);
    value.core().pointer().cast()
}

fn text(value: &Variant) -> String {
    value.as_bstr().expect("a String result").to_string()
}

fn long(value: i32) -> Arg {
    Arg::value(Variant::from_i32(value))
}

fn string(value: &str) -> Arg {
    Arg::value(Variant::from_string(value))
}

struct Directory(PathBuf);

impl Directory {
    fn new(case: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("calcvba-comlib-{}-{case}", std::process::id()));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/native/comlibrary")
}

fn build(directory: &Directory) -> Server {
    build_project(directory, fixture().join("Ledger.basproj"))
}

fn build_project(directory: &Directory, project_path: PathBuf) -> Server {
    let output = build_native_com_library(&NativeLibraryBuildOptions {
        project_path,
        out_dir: directory.0.join("out"),
        template_path: None,
    })
    .unwrap();
    assert_eq!(output.dll_path.extension().unwrap(), "so");
    let descriptor: ComServerDescriptor = serde_json::from_slice(
        &std::fs::read(output.dll_path.with_extension("comserver.json")).unwrap(),
    )
    .unwrap();
    let idl = std::fs::read_to_string(output.dll_path.with_extension("idl")).unwrap();
    assert!(idl.contains("interface IAccount : IDispatch"), "{idl}");
    let map = std::fs::read_to_string(&output.map_path).unwrap();
    assert!(map.contains("DllGetClassObject\t"), "{map}");
    Server {
        library: OwnedLibrary::load(output.dll_path.to_str().unwrap()).unwrap(),
        descriptor,
    }
}

#[test]
fn com_library_exports_only_the_in_process_server_entries() {
    use object::Object;

    let directory = Directory::new("exports");
    let output = build_native_com_library(&NativeLibraryBuildOptions {
        project_path: fixture().join("Ledger.basproj"),
        out_dir: directory.0.join("out"),
        template_path: None,
    })
    .unwrap();
    let bytes = std::fs::read(&output.dll_path).unwrap();
    let file = object::File::parse(bytes.as_slice()).unwrap();
    let mut names: Vec<_> = file
        .exports()
        .unwrap()
        .into_iter()
        .map(|export| std::str::from_utf8(export.name()).unwrap())
        .collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "CalcVbaFreeBstr",
            "CalcVbaGetLastError",
            "CalcVbaGetLastErrorHelp",
            "CalcVbaShutdown",
            "DllCanUnloadNow",
            "DllGetClassObject",
        ]
    );
}

#[test]
fn concurrent_class_factory_activation_uses_no_shared_entry_table() {
    use object::{Object, ObjectSection};

    let directory = Directory::new("concurrent_factory");
    let project_path = directory.0.join("Probe.basproj");
    std::fs::write(
        &project_path,
        r#"<Project Sdk="CalcVBA.Sdk/0.1.0">
  <PropertyGroup><OutputType>ComLibrary</OutputType></PropertyGroup>
  <ItemGroup><ClassModule Include="ProbeClass.cls"><Instancing>MultiUse</Instancing></ClassModule></ItemGroup>
</Project>"#,
    )
    .unwrap();
    std::fs::write(
        directory.0.join("ProbeClass.cls"),
        "VERSION 1.0 CLASS\r\nBEGIN\r\n  MultiUse = -1\r\nEND\r\n\
         Attribute VB_Name = \"ProbeClass\"\r\nAttribute VB_Creatable = True\r\n\
         Attribute VB_Exposed = True\r\nPublic Function Answer() As Long\r\nAnswer = 42\r\nEnd Function\r\n",
    )
    .unwrap();
    let output = build_native_com_library(&NativeLibraryBuildOptions {
        project_path,
        out_dir: directory.0.join("out"),
        template_path: None,
    })
    .unwrap();
    let bytes = std::fs::read(&output.dll_path).unwrap();
    let image = object::File::parse(bytes.as_slice()).unwrap();
    let writable = image.section_by_name(".cvbdata").unwrap();
    assert_eq!(
        writable.size(),
        size_of::<calcvba_rt_abi::native_export::Context>() as u64,
        "a project without globals needs only its context in writable image data"
    );

    let server = Server {
        library: OwnedLibrary::load(output.dll_path.to_str().unwrap()).unwrap(),
        descriptor: serde_json::from_slice(
            &std::fs::read(output.dll_path.with_extension("comserver.json")).unwrap(),
        )
        .unwrap(),
    };
    let activate = server.export("DllGetClassObject");
    let clsid = server.clsid("ProbeClass");
    let ready = std::sync::Barrier::new(2);
    let statuses = std::thread::scope(|scope| {
        let activate = || {
            ready.wait();
            let mut out = ptr::null_mut();
            // SAFETY: the live image's export has the class-object ABI. The successful
            // caller owns its returned reference.
            unsafe {
                let get = std::mem::transmute::<
                    usize,
                    extern "C" fn(*const Guid, *const Guid, *mut *mut c_void) -> i32,
                >(activate);
                let status = get(&clsid, &guid(IID_ICLASSFACTORY), &mut out);
                if status == 0 {
                    assert_eq!(release(out), 0);
                } else {
                    assert!(out.is_null());
                }
                status
            }
        };
        let first = scope.spawn(activate);
        let second = scope.spawn(activate);
        [first.join().unwrap(), second.join().unwrap()]
    });
    assert!(matches!(
        statuses,
        [0, E_WRONG_THREAD] | [E_WRONG_THREAD, 0]
    ));
    assert_eq!(server.can_unload(), 0);
}

#[test]
fn live_class_factories_keep_the_image_loaded() {
    let directory = Directory::new("factory_lifetime");
    let server = build(&directory);
    let clsid = server.clsid("Account");
    assert_eq!(server.can_unload(), 0);
    assert_eq!(
        server.class_object(&clsid, &guid(IID_IDISPATCH)),
        Err(E_NOINTERFACE)
    );
    assert_eq!(server.can_unload(), 0, "a rejected query leaves no factory");

    let first = server
        .class_object(&clsid, &guid(IID_ICLASSFACTORY))
        .unwrap();
    let second = server.class_object(&clsid, &guid(IID_IUNKNOWN)).unwrap();
    let while_both_live = server.can_unload();
    // SAFETY: both class object pointers own one factory reference.
    unsafe {
        assert_eq!(release(first), 0);
        let while_one_lives = server.can_unload();
        assert_eq!(release(second), 0);
        assert_eq!(while_both_live, 1, "both factories are live");
        assert_eq!(while_one_lives, 1, "one factory is still live");
    }
    assert_eq!(server.can_unload(), 0, "the last factory was released");
}

#[test]
fn rejected_automation_arguments_leave_byref_values_unchanged() {
    let directory = Directory::new("rejected_arguments");
    let server = build(&directory);
    let account = server.create("Account", &guid(IID_IDISPATCH)).unwrap();
    let mut value = Variant::from_f64(1.5);
    let refused = server
        .invoke(
            account,
            "Adjust",
            METHOD,
            vec![Arg::by_ref(VT_VARIANT, &mut value), string("invalid")],
            &[],
        )
        .unwrap_err();
    let after_refusal = value.clone();
    let raised = server
        .invoke(
            account,
            "Adjust",
            METHOD,
            vec![Arg::by_ref(VT_VARIANT, &mut value), long(0)],
            &[],
        )
        .unwrap_err();
    // SAFETY: the test owns one live Account reference.
    unsafe { assert_eq!(release(account), 0) };
    assert_eq!(refused.scode, 0x800A_000Du32 as i32);
    assert_eq!(after_refusal, Variant::from_f64(1.5));
    assert_eq!(raised.scode, 0x800A_0201u32 as i32);
    assert_eq!(value, Variant::from_i32(3));
}

#[test]
fn com_library_serves_class_objects_dual_vtables_and_idispatch_in_process() {
    let directory = Directory::new("server");
    let server = build(&directory);
    assert_eq!(server.can_unload(), 0, "nothing is alive before activation");
    assert_eq!(
        server.class_object(
            &guid("11111111-2222-3333-4444-555555555555"),
            &guid(IID_ICLASSFACTORY)
        ),
        Err(CLASS_E_CLASSNOTAVAILABLE)
    );
    assert_eq!(
        server.class_object(&server.clsid("Account"), &guid(IID_IDISPATCH)),
        Err(E_NOINTERFACE),
        "a class object is IUnknown and IClassFactory"
    );
    let first = server.create("Account", &guid(IID_IDISPATCH)).unwrap();
    let second = server.create("Account", &guid(IID_IUNKNOWN)).unwrap();
    assert_eq!(server.can_unload(), 1, "two instances are alive");
    let interface = guid(
        &server
            .descriptor
            .classes
            .iter()
            .find(|c| c.class_name == "Account")
            .unwrap()
            .default_interface_iid,
    );
    // SAFETY: the calls below use each member's dual-interface signature on live objects.
    unsafe {
        // QueryInterface: IUnknown, IDispatch and the class's own interface are one object.
        let query = std::mem::transmute::<
            usize,
            extern "C" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32,
        >(slot(first, 0));
        for iid in [guid(IID_IUNKNOWN), guid(IID_IDISPATCH), interface] {
            let mut out = ptr::null_mut();
            assert_eq!(query(first, &iid, &mut out), 0);
            assert_eq!(out, first);
            assert_eq!(release(first), 1);
        }
        let mut out = ptr::null_mut();
        assert_eq!(
            query(first, &guid(IID_ICLASSFACTORY), &mut out),
            E_NOINTERFACE
        );
        assert!(out.is_null());

        // Early bound: the vtable entries are the compiled members.
        let method = |name: &str| server.member("Account", name, ComInvokeKind::Method);
        let add = std::mem::transmute::<usize, extern "C" fn(*mut c_void, i32, i32, *mut i32) -> i32>(
            slot(first, method("Add")),
        );
        let mut sum = 0;
        assert_eq!(add(first, 2, 3, &mut sum), 0);
        assert_eq!(sum, 15);
        let get = std::mem::transmute::<usize, extern "C" fn(*mut c_void, *mut i32) -> i32>(slot(
            second,
            server.member("Account", "Value", ComInvokeKind::PropertyGet),
        ));
        let mut value = 0;
        assert_eq!(get(second, &mut value), 0);
        assert_eq!(value, 10, "each instance has its own state");
        let put = std::mem::transmute::<usize, extern "C" fn(*mut c_void, i32) -> i32>(slot(
            first,
            server.member("Account", "Value", ComInvokeKind::PropertyPut),
        ));
        assert_eq!(put(first, 41), 0);
        let exchange = std::mem::transmute::<
            usize,
            extern "C" fn(*mut c_void, *mut i32, *mut i32) -> i32,
        >(slot(first, method("Exchange")));
        let (mut passed, mut old) = (7, 0);
        assert_eq!(exchange(first, &mut passed, &mut old), 0);
        assert_eq!((old, passed), (7, 41));
        let echo = std::mem::transmute::<
            usize,
            extern "C" fn(*mut c_void, *mut u16, *mut *mut u16) -> i32,
        >(slot(first, method("Echo")));
        let input = BStr::from("hello").into_raw_bstr();
        let mut output = ptr::null_mut();
        assert_eq!(echo(first, input, &mut output), 0);
        drop(BStr::from_raw_bstr(input));
        assert_eq!(server.free_bstr(output), "hello:42");
        let rename = std::mem::transmute::<usize, extern "C" fn(*mut c_void, *mut *mut u16) -> i32>(
            slot(first, method("Rename")),
        );
        let mut name = BStr::from("main").into_raw_bstr();
        assert_eq!(rename(first, &mut name), 0);
        assert_eq!(server.free_bstr(name), "MAIN!");
        let flag = std::mem::transmute::<usize, extern "C" fn(*mut c_void, i16, *mut i16) -> i32>(
            slot(first, method("Flag")),
        );
        let mut state = 1;
        assert_eq!(flag(first, -1, &mut state), 0);
        assert_eq!(state, 0);
        let ratio = std::mem::transmute::<
            usize,
            extern "C" fn(*mut c_void, f64, f64, *mut f64) -> i32,
        >(slot(first, method("Ratio")));
        let mut quotient = 0.0;
        assert_eq!(ratio(first, 1.0, 4.0, &mut quotient), 0);
        assert_eq!(quotient, 0.25);
        // A VBA error is the member's HRESULT, and CalcVbaGetLastError describes it.
        assert_eq!(ratio(first, 1.0, 0.0, &mut quotient), 0x800A_000Bu32 as i32);
        let fail = std::mem::transmute::<usize, extern "C" fn(*mut c_void, *mut i32) -> i32>(slot(
            first,
            method("Fail"),
        ));
        assert_eq!(fail(first, &mut value), 0x800A_0201u32 as i32);
        let last = std::mem::transmute::<usize, extern "C" fn(*mut *mut u16, *mut *mut u16) -> i32>(
            server.export("CalcVbaGetLastError"),
        );
        let (mut source, mut description) = (ptr::null_mut(), ptr::null_mut());
        assert_eq!(last(&mut source, &mut description), 513);
        assert_eq!(server.free_bstr(source), "Ledger");
        assert_eq!(server.free_bstr(description), "compiled failure");
        // A by-value Variant is passed in memory, as the System V ABI passes a 24-byte struct.
        let describe = std::mem::transmute::<
            usize,
            extern "C" fn(*mut c_void, Arg, *mut Variant) -> i32,
        >(slot(first, method("Describe")));
        let mut described = Variant::empty();
        let note = Arg::value(Variant::from_f64(2.5));
        assert_eq!(describe(first, note, &mut described), 0);
        drop(note.take());
        assert_eq!(text(&described), "Double:2.5");
    }

    // Late bound: names, coercion, references, optional and named arguments.
    let (status, ids) = server.dispid(first, &["ADD", "right", "LEFT"]);
    assert_eq!((status, &ids[1..]), (0, &[1, 0][..]));
    assert_eq!(
        server.dispid(first, &["Missing"]),
        (DISP_E_UNKNOWNNAME, vec![-1])
    );
    assert_eq!(
        server.dispid(first, &["Add", "other"]).0,
        DISP_E_UNKNOWNNAME
    );
    let call =
        |name: &str, arguments: Vec<Arg>| server.invoke(first, name, METHOD | GET, arguments, &[]);
    // 42 + CLng("4") + CLng(2.5): VBA's conversions, 2.5 rounding to even.
    let sum = call("Add", vec![string("4"), Arg::value(Variant::from_f64(2.5))]).unwrap();
    assert_eq!((sum.core().raw_vt(), sum.as_i32()), (VT_I4, Some(48)));
    assert_eq!(
        server
            .invoke(first, "Add", METHOD, vec![long(1), long(1)], &[0, 1])
            .unwrap()
            .as_i32(),
        Some(50),
        "both arguments by name"
    );
    assert_eq!(call("Value", vec![]).unwrap().as_i32(), Some(50));
    assert_eq!(
        server.invoke(
            first,
            "Value",
            PUT,
            vec![Arg::value(Variant::from_f64(40.5))],
            &[-3]
        ),
        Ok(Variant::empty())
    );
    assert_eq!(call("Value", vec![]).unwrap().as_i32(), Some(40));
    assert_eq!(
        text(&call("Echo", vec![string("late")]).unwrap()),
        "late:40"
    );
    // ByRef Long: the caller's own Long, a Variant holding a Long, and a Variant holding a
    // Double, which takes the parameter's type.
    let mut cell = 7i32;
    let old = call("Exchange", vec![Arg::by_ref(VT_I4, &mut cell)]).unwrap();
    assert_eq!((old.as_i32(), cell), (Some(7), 40));
    let mut held = Variant::from_i32(8);
    let old = call("Exchange", vec![Arg::by_ref(VT_VARIANT, &mut held)]).unwrap();
    assert_eq!((old.as_i32(), held.as_i32()), (Some(8), Some(41)));
    let mut held = Variant::from_f64(9.0);
    let old = call("Exchange", vec![Arg::by_ref(VT_VARIANT, &mut held)]).unwrap();
    assert_eq!(old.as_i32(), Some(9));
    assert_eq!((held.core().raw_vt(), held.as_i32()), (VT_I4, Some(42)));
    // A by-value argument for a ByRef parameter is a temporary.
    assert_eq!(call("Exchange", vec![long(3)]).unwrap().as_i32(), Some(3));
    let mut name = Variant::from_string("late");
    assert_eq!(
        call("Rename", vec![Arg::by_ref(VT_VARIANT, &mut name)]),
        Ok(Variant::empty())
    );
    assert_eq!(text(&name), "LATE!");
    assert_eq!(text(&call("Describe", vec![]).unwrap()), "none");
    assert_eq!(text(&call("Describe", vec![long(5)]).unwrap()), "Long:5");
    assert_eq!(
        call("Flag", vec![long(0)]).unwrap().as_bool(),
        Some(true),
        "Not CBool(0)"
    );

    // Failures: the VBA error in EXCEPINFO, and Invoke's own argument errors.
    let failure = call("Fail", vec![]).unwrap_err();
    assert_eq!(
        failure,
        Failure {
            status: DISP_E_EXCEPTION,
            scode: 0x800A_0201u32 as i32,
            source: "Ledger".into(),
            description: "compiled failure".into(),
            argument: u32::MAX,
        }
    );
    let failure = call("Ratio", vec![long(1), long(0)]).unwrap_err();
    assert_eq!(
        (failure.status, failure.scode, failure.description.as_str()),
        (DISP_E_EXCEPTION, 0x800A_000Bu32 as i32, "Division by zero")
    );
    assert_eq!(failure.source, "CalcVbaLedger");
    // An argument the parameter's type cannot take is the VBA error a VBA caller gets.
    let failure = call("Add", vec![string("x"), long(1)]).unwrap_err();
    assert_eq!(
        (failure.status, failure.scode, failure.description.as_str()),
        (DISP_E_EXCEPTION, 0x800A_000Du32 as i32, "Type mismatch")
    );
    let failure = call("Add", vec![long(1), Arg::value(Variant::from_f64(1e10))]).unwrap_err();
    assert_eq!(
        (failure.status, failure.scode, failure.description.as_str()),
        (DISP_E_EXCEPTION, 0x800A_0006u32 as i32, "Overflow")
    );
    assert_eq!(
        call("Add", vec![long(1)]).unwrap_err().status,
        DISP_E_BADPARAMCOUNT
    );
    assert_eq!(
        call("Add", vec![long(1), long(2), long(3)])
            .unwrap_err()
            .status,
        DISP_E_BADPARAMCOUNT
    );
    let failure = call(
        "Add",
        vec![
            long(1),
            Arg::value(Variant::from_scode(0x8002_0004u32 as i32)),
        ],
    )
    .unwrap_err();
    assert_eq!(
        (failure.status, failure.scode, failure.description.as_str()),
        (
            DISP_E_EXCEPTION,
            0x800A_01C1u32 as i32,
            "Argument not optional"
        ),
        "the Missing marker for a required parameter"
    );
    assert_eq!(
        server
            .invoke_id(first, 0x7777, METHOD, vec![], &[])
            .unwrap_err()
            .status,
        DISP_E_MEMBERNOTFOUND
    );
    assert_eq!(
        server
            .invoke(first, "Add", PUT, vec![long(1)], &[-3])
            .unwrap_err()
            .status,
        DISP_E_MEMBERNOTFOUND,
        "a method is not a property put"
    );
    assert_eq!(
        server.create("Account", &guid(IID_ICLASSFACTORY)),
        Err(E_NOINTERFACE)
    );
    assert_eq!(
        server.create_in("Account", &guid(IID_IUNKNOWN), first),
        Err(CLASS_E_NOAGGREGATION)
    );

    // Lifetime: the last Release runs Class_Terminate; the server may unload when none is left.
    let open = |object: *mut c_void| {
        server
            .invoke(object, "OpenCount", METHOD, vec![], &[])
            .unwrap()
    };
    assert_eq!(open(first).as_i32(), Some(2));
    // SAFETY: each pointer holds the one reference its creation returned.
    unsafe {
        assert_eq!(release(second), 0);
    }
    assert_eq!(open(first).as_i32(), Some(1));
    // A foreign thread runs no VBA: its calls are refused, and its final Release leaves the
    // Class_Terminate to the owning thread's next call.
    let third = server.create("Account", &guid(IID_IDISPATCH)).unwrap();
    assert_eq!(open(first).as_i32(), Some(2));
    let (address, dispatch) = (third as usize, slot_address(third, 6));
    let refused = std::thread::spawn(move || {
        let object = address as *mut c_void;
        // SAFETY: Invoke and Release of a live object, from a thread that does not own it.
        unsafe {
            let invoke = std::mem::transmute::<
                usize,
                extern "C" fn(
                    *mut c_void,
                    i32,
                    *const Guid,
                    u32,
                    u16,
                    *mut DispParams,
                    *mut Variant,
                    *mut ExcepInfo,
                    *mut u32,
                ) -> i32,
            >(dispatch);
            let status = invoke(
                object,
                0,
                ptr::null(),
                0,
                METHOD,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            );
            (status, release(object))
        }
    })
    .join()
    .unwrap();
    assert_eq!(refused, (E_WRONG_THREAD, 0));
    assert_eq!(
        open(first).as_i32(),
        Some(1),
        "the queued Class_Terminate ran before this call's body"
    );
    assert_eq!(server.can_unload(), 1);
    // SAFETY: the last reference of the last instance.
    unsafe {
        assert_eq!(release(first), 0);
    }
    assert_eq!(server.can_unload(), 0);
    // SAFETY: the owning thread shuts the image down before it unloads.
    unsafe {
        let shutdown =
            std::mem::transmute::<usize, extern "C" fn() -> i32>(server.export("CalcVbaShutdown"));
        assert_eq!(shutdown(), 0);
    }
}

/// A server's own objects cross the boundary as themselves. A member returns `Me` and the
/// client gets the pointer it already holds; the client hands an object back and the member
/// has its own instance; a class that is public but not creatable is reached through a member
/// and is as much a COM object as a creatable one.
#[test]
fn com_library_objects_cross_the_boundary_as_themselves() {
    let directory = Directory::new("objects");
    let server = build(&directory);
    let iid = |class: &str| {
        guid(
            &server
                .descriptor
                .classes
                .iter()
                .find(|c| c.class_name == class)
                .unwrap()
                .default_interface_iid,
        )
    };
    let account = server.create("Account", &guid(IID_IDISPATCH)).unwrap();
    let other = server.create("Account", &iid("Account")).unwrap();
    let get = METHOD | GET;
    let call = |object: *mut c_void, name: &str, arguments: Vec<Arg>| {
        server.invoke(object, name, get, arguments, &[])
    };
    let query = |object: *mut c_void, iid: &Guid| {
        let mut out = ptr::null_mut();
        // SAFETY: slot 0 of every COM interface is QueryInterface.
        let status = unsafe {
            std::mem::transmute::<
                usize,
                extern "C" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32,
            >(slot(object, 0))(object, iid, &mut out)
        };
        (status, out)
    };

    // Me is the object the client holds: one identity, late bound and early bound.
    let me = call(account, "Self", vec![]).unwrap();
    assert_eq!(pointer(&me), account);
    drop(me);
    // SAFETY: Self's dual-interface signature on a live object.
    unsafe {
        let own = std::mem::transmute::<usize, extern "C" fn(*mut c_void, *mut *mut c_void) -> i32>(
            slot(
                account,
                server.member("Account", "Self", ComInvokeKind::Method),
            ),
        );
        let mut out = ptr::null_mut();
        assert_eq!(own(account, &mut out), 0);
        assert_eq!(out, account);
        assert_eq!(release(out), 1);
    }
    let picked = call(account, "Pick", vec![Arg::value(Variant::from_bool(true))]).unwrap();
    assert_eq!(pointer(&picked), account, "an object in a Variant result");
    drop(picked);

    // An object the client passes is the instance itself: Is, and its members.
    assert_eq!(
        call(account, "Same", vec![Arg::object(account)])
            .unwrap()
            .as_bool(),
        Some(true)
    );
    assert_eq!(
        call(account, "Same", vec![Arg::object(other)])
            .unwrap()
            .as_bool(),
        Some(false)
    );
    server
        .invoke(other, "Value", PUT, vec![long(5)], &[-3])
        .unwrap();
    assert_eq!(
        call(account, "Sum", vec![Arg::object(other)])
            .unwrap()
            .as_i32(),
        Some(15),
        "a parameter typed as the class"
    );

    // Entry is PublicNotCreatable: no class object, and an instance comes from a member.
    assert_eq!(
        server.class_object(&server.clsid("Entry"), &guid(IID_ICLASSFACTORY)),
        Err(CLASS_E_CLASSNOTAVAILABLE)
    );
    let posted = call(account, "Post", vec![long(7)]).unwrap();
    let entry = pointer(&posted);
    for interface in [guid(IID_IUNKNOWN), guid(IID_IDISPATCH), iid("Entry")] {
        assert_eq!(query(entry, &interface), (0, entry));
        // SAFETY: the reference QueryInterface added.
        unsafe {
            assert_eq!(release(entry), 1);
        }
    }
    assert_eq!(query(entry, &iid("Account")).0, E_NOINTERFACE);
    assert_eq!(call(entry, "Amount", vec![]).unwrap().as_i32(), Some(7));
    // SAFETY: Amount's dual-interface signature on a live object.
    unsafe {
        let amount =
            std::mem::transmute::<usize, extern "C" fn(*mut c_void, *mut i32) -> i32>(slot(
                entry,
                server.member("Entry", "Amount", ComInvokeKind::PropertyGet),
            ));
        let mut value = 0;
        assert_eq!(amount(entry, &mut value), 0);
        assert_eq!(value, 7);
    }
    let owner = call(entry, "Owner", vec![]).unwrap();
    assert_eq!(
        pointer(&owner),
        account,
        "the Account the Entry was posted to"
    );
    drop(owner);
    // An Entry is not an Account: the member fails with a VBA error (which one is the
    // engines' common answer, in the agreement test).
    let failure = call(account, "Sum", vec![Arg::object(entry)]).unwrap_err();
    assert_eq!(failure.status, DISP_E_EXCEPTION);

    // Lifetime is one count per object: the Entry keeps its Account alive.
    let open = |object: *mut c_void| call(object, "OpenCount", vec![]).unwrap().as_i32();
    assert_eq!(open(account), Some(2));
    // SAFETY: the client's references, each released once.
    unsafe {
        assert_eq!(release(other), 0);
        assert_eq!(
            open(account),
            Some(1),
            "the last Release ran Class_Terminate"
        );
        assert_eq!(release(account), 1, "the Entry holds the Account");
    }
    let owner = call(entry, "Owner", vec![]).unwrap();
    assert_eq!(open(pointer(&owner)), Some(1));
    drop(owner);
    assert_eq!(server.can_unload(), 1);
    drop(posted);
    // The Entry went and with it the Account, whose Class_Terminate ran inside that last
    // Release: a thread that runs no VBA already sees nothing left.
    let unload = server.export("DllCanUnloadNow");
    let elsewhere = std::thread::spawn(move || {
        // SAFETY: DllCanUnloadNow takes nothing and may be called on any thread.
        unsafe { std::mem::transmute::<usize, extern "C" fn() -> i32>(unload)() }
    });
    assert_eq!(elsewhere.join().unwrap(), 0);
    assert_eq!(server.can_unload(), 0);
    // SAFETY: the owning thread shuts the image down before it unloads.
    unsafe {
        let shutdown =
            std::mem::transmute::<usize, extern "C" fn() -> i32>(server.export("CalcVbaShutdown"));
        assert_eq!(shutdown(), 0);
    }
}

/// `QueryInterface` on a live interface pointer.
/// A client's own `IDispatch` object, as a host hands one to an in-process server: `Answer(n)`
/// calls back into the server before it answers, `Bump` adds one to its ByRef argument,
/// `Note` is a property it keeps and `Fail` raises its own error. Its default member adds
/// 1000 to its argument, and it enumerates [`LISTENER_ITEMS`].
#[repr(C)]
struct Listener {
    table: *const [usize; 7],
    references: std::cell::Cell<u32>,
    server: *const Server,
    account: *mut c_void,
    note: std::cell::RefCell<String>,
    seen: std::cell::RefCell<Vec<String>>,
    /// The enumerators it handed out that are still alive.
    enumerators: std::cell::Cell<i32>,
    fetches: std::cell::Cell<usize>,
    /// How many of its enumerators were alive at each fetch.
    live_at_fetch: std::cell::RefCell<Vec<i32>>,
    fail_on_fetch: std::cell::Cell<Option<usize>>,
    /// The objects `Owner` and `Keep` were given, each with a reference of the listener's.
    held: std::cell::RefCell<Vec<*mut c_void>>,
    /// What `Cell(row, column) = value` and the default member's put stored.
    cells: std::cell::RefCell<Vec<(i32, i32, i32)>>,
}

impl Listener {
    fn new(server: &Server, account: *mut c_void) -> Self {
        static TABLE: std::sync::OnceLock<[usize; 7]> = std::sync::OnceLock::new();
        Self {
            table: TABLE.get_or_init(|| {
                [
                    listener_query as *const () as usize,
                    listener_add as *const () as usize,
                    listener_release as *const () as usize,
                    listener_type_info_count as *const () as usize,
                    listener_type_info as *const () as usize,
                    listener_ids as *const () as usize,
                    listener_invoke as *const () as usize,
                ]
            }),
            references: std::cell::Cell::new(1),
            server,
            account,
            note: std::cell::RefCell::new(String::new()),
            seen: std::cell::RefCell::new(Vec::new()),
            enumerators: std::cell::Cell::new(0),
            fetches: std::cell::Cell::new(0),
            live_at_fetch: std::cell::RefCell::new(Vec::new()),
            fail_on_fetch: std::cell::Cell::new(None),
            held: std::cell::RefCell::new(Vec::new()),
            cells: std::cell::RefCell::new(Vec::new()),
        }
    }
}

const LISTENER_ITEMS: [i32; 3] = [10, 20, 12];
const DISPID_NEWENUM: i32 = -4;
const IID_IENUMVARIANT: &str = "00020404-0000-0000-C000-000000000046";
const VT_UNKNOWN: u16 = 13;

/// The listener's `IEnumVARIANT`, freed by its last `Release`.
#[repr(C)]
struct ListenerItems {
    table: *const [usize; 7],
    references: std::cell::Cell<u32>,
    owner: *const Listener,
    at: std::cell::Cell<usize>,
}

static LISTENER_ITEMS_TABLE: std::sync::OnceLock<[usize; 7]> = std::sync::OnceLock::new();

unsafe extern "C" fn items_query(
    this: *mut ListenerItems,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> i32 {
    // SAFETY: a live enumerator and the caller's readable IID and writable result.
    unsafe {
        if *iid == guid(IID_IUNKNOWN) || *iid == guid(IID_IENUMVARIANT) {
            items_add(this);
            out.write(this.cast());
            0
        } else {
            out.write(ptr::null_mut());
            E_NOINTERFACE
        }
    }
}

unsafe extern "C" fn items_add(this: *mut ListenerItems) -> u32 {
    // SAFETY: a live enumerator.
    let this = unsafe { &*this };
    this.references.set(this.references.get() + 1);
    this.references.get()
}

unsafe extern "C" fn items_release(this: *mut ListenerItems) -> u32 {
    // SAFETY: a live enumerator the listener boxed; its last reference frees it.
    unsafe {
        let left = (*this).references.get() - 1;
        (*this).references.set(left);
        if left == 0 {
            let owner = &*(*this).owner;
            owner.enumerators.set(owner.enumerators.get() - 1);
            drop(Box::from_raw(this));
        }
        left
    }
}

unsafe extern "C" fn items_next(
    this: *mut ListenerItems,
    count: u32,
    items: *mut Variant,
    fetched: *mut u32,
) -> i32 {
    // SAFETY: a live enumerator, `count` writable cells and an optional writable count.
    unsafe {
        let this = &*this;
        let owner = &*this.owner;
        let fetch = owner.fetches.get() + 1;
        owner.fetches.set(fetch);
        owner
            .live_at_fetch
            .borrow_mut()
            .push(owner.enumerators.get());
        if owner.fail_on_fetch.get() == Some(fetch) {
            if !fetched.is_null() {
                fetched.write(0);
            }
            return 0x800A_0005u32 as i32;
        }
        let mut given = 0;
        while given < count && this.at.get() < LISTENER_ITEMS.len() {
            items
                .add(given as usize)
                .write(Variant::from_i32(LISTENER_ITEMS[this.at.get()]));
            this.at.set(this.at.get() + 1);
            given += 1;
        }
        if !fetched.is_null() {
            fetched.write(given);
        }
        // S_FALSE when the items ran out.
        i32::from(given < count)
    }
}

unsafe extern "C" fn items_unsupported() -> i32 {
    0x8000_4001u32 as i32
}

const LISTENER_ANSWER: i32 = 7;
const LISTENER_BUMP: i32 = 8;
const LISTENER_NOTE: i32 = 9;
const LISTENER_FAIL: i32 = 10;
const LISTENER_CHILD: i32 = 11;
const LISTENER_OWNER: i32 = 12;
const LISTENER_KEEP: i32 = 13;
const LISTENER_CELL: i32 = 14;
const LISTENER_GIVE: i32 = 15;
const LISTENER_SWAP: i32 = 16;
const LISTENER_COUNT2: i32 = 17;
const VT_ERROR: u16 = 10;
const DISP_E_PARAMNOTFOUND: u32 = 0x8002_0004;
const PUTREF: u16 = 8;
const DISPID_PROPERTYPUT: i32 = -3;

unsafe extern "C" fn listener_query(
    this: *mut Listener,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> i32 {
    // SAFETY: a live listener and the caller's readable IID and writable result.
    unsafe {
        if *iid == guid(IID_IUNKNOWN) || *iid == guid(IID_IDISPATCH) {
            listener_add(this);
            out.write(this.cast());
            0
        } else {
            out.write(ptr::null_mut());
            E_NOINTERFACE
        }
    }
}

unsafe extern "C" fn listener_add(this: *mut Listener) -> u32 {
    // SAFETY: a live listener.
    let this = unsafe { &*this };
    this.references.set(this.references.get() + 1);
    this.references.get()
}

unsafe extern "C" fn listener_release(this: *mut Listener) -> u32 {
    // SAFETY: a live listener; the test owns its storage.
    let this = unsafe { &*this };
    this.references.set(this.references.get() - 1);
    this.references.get()
}

unsafe extern "C" fn listener_type_info_count(_: *mut Listener, count: *mut u32) -> i32 {
    // SAFETY: the caller's writable count.
    unsafe { count.write(0) };
    0
}

unsafe extern "C" fn listener_type_info(
    _: *mut Listener,
    _: u32,
    _: u32,
    out: *mut *mut c_void,
) -> i32 {
    // SAFETY: the caller's writable result.
    unsafe { out.write(ptr::null_mut()) };
    0x8000_4001u32 as i32
}

unsafe extern "C" fn listener_ids(
    _: *mut Listener,
    _: *const Guid,
    names: *const *const u16,
    count: u32,
    _: u32,
    ids: *mut i32,
) -> i32 {
    let mut status = 0;
    for index in 0..count as usize {
        let mut name = String::new();
        // SAFETY: `count` NUL-terminated names and as many writable DISPIDs.
        unsafe {
            let mut at = names.add(index).read();
            while *at != 0 {
                name.push(char::from_u32(u32::from(*at)).unwrap());
                at = at.add(1);
            }
        }
        let id = match (index, name.to_lowercase().as_str()) {
            (0, "answer") => LISTENER_ANSWER,
            (0, "bump") => LISTENER_BUMP,
            (0, "note") => LISTENER_NOTE,
            (0, "fail") => LISTENER_FAIL,
            (0, "child") => LISTENER_CHILD,
            (0, "owner") => LISTENER_OWNER,
            (0, "keep") => LISTENER_KEEP,
            (0, "cell") => LISTENER_CELL,
            (0, "give") => LISTENER_GIVE,
            (0, "swap") => LISTENER_SWAP,
            (0, "count2") => LISTENER_COUNT2,
            // Answer's one parameter.
            (1, "question") => 0,
            _ => {
                status = DISP_E_UNKNOWNNAME;
                -1
            }
        };
        // SAFETY: as above.
        unsafe { ids.add(index).write(id) };
    }
    status
}

/// The whole number an argument holds, itself or through `VT_BYREF | VT_VARIANT`.
unsafe fn listener_long(argument: *mut Arg) -> (i32, *mut Variant) {
    // SAFETY: an initialised VARIANTARG of the call; a reference in it is to a live Variant.
    unsafe {
        let bytes = argument.read().0;
        let cell = if u16::from_le_bytes([bytes[0], bytes[1]]) == VT_BYREF | VT_VARIANT {
            usize::from_le_bytes(bytes[8..16].try_into().unwrap()) as *mut Variant
        } else {
            argument.cast::<Variant>()
        };
        let core = (*cell).core();
        let data = core.data_bytes();
        let value = match core.raw_vt() {
            // An Integer literal stays an Integer on its way here.
            2 => i32::from(i16::from_le_bytes([data[0], data[1]])),
            VT_I4 => i32::from_le_bytes([data[0], data[1], data[2], data[3]]),
            other => panic!("an Integer or a Long, not VARTYPE {other}"),
        };
        (value, cell)
    }
}

#[allow(clippy::too_many_arguments)]
unsafe extern "C" fn listener_invoke(
    this: *mut Listener,
    dispid: i32,
    _: *const Guid,
    _: u32,
    flags: u16,
    params: *mut DispParams,
    result: *mut Variant,
    exception: *mut ExcepInfo,
    _: *mut u32,
) -> i32 {
    // SAFETY: a live listener, the server's DISPPARAMS and its writable result and EXCEPINFO.
    unsafe {
        let this = &*this;
        let params = &*params;
        // A call without named arguments may give a null array.
        let named = match params.named_count {
            0 => &[][..],
            count => std::slice::from_raw_parts(params.named, count as usize),
        };
        this.seen.borrow_mut().push(format!(
            "id={dispid} flags={flags} arguments={} named={named:?}",
            params.count
        ));
        match dispid {
            LISTENER_ANSWER if flags & METHOD != 0 && params.count == 1 => {
                let (question, _) = listener_long(params.arguments);
                // While the server's member waits for this answer, call the server again.
                let value = (*this.server)
                    .invoke(this.account, "Value", METHOD | GET, vec![], &[])
                    .unwrap()
                    .as_i32()
                    .unwrap();
                result.write(Variant::from_i32(question * 100 + value));
                0
            }
            LISTENER_BUMP if flags & METHOD != 0 && params.count == 1 => {
                let (value, cell) = listener_long(params.arguments);
                *cell = Variant::from_i32(value + 1);
                0
            }
            LISTENER_NOTE if flags == PUT && params.count == 1 => {
                // The server's String stays the server's: the listener keeps a copy.
                let value = std::mem::ManuallyDrop::new(std::mem::transmute::<Arg, Variant>(
                    *params.arguments,
                ));
                *this.note.borrow_mut() = text(&value);
                0
            }
            LISTENER_NOTE if flags & GET != 0 && params.count == 0 => {
                result.write(Variant::from_string(this.note.borrow().as_str()));
                0
            }
            // `Child`: the listener itself, as an object result with its own reference.
            LISTENER_CHILD if flags & GET != 0 && params.count == 0 => {
                this.references.set(this.references.get() + 1);
                let mut cell = Arg([0; 24]);
                cell.0[..2].copy_from_slice(&VT_DISPATCH.to_le_bytes());
                cell.0[8..16].copy_from_slice(&(ptr::from_ref(this) as usize).to_le_bytes());
                result.cast::<Arg>().write(cell);
                0
            }
            // `Set Owner = object` and `Keep object`: the listener keeps the object.
            LISTENER_OWNER | LISTENER_KEEP
                if params.count == 1
                    && (dispid == LISTENER_KEEP && flags & METHOD != 0
                        || dispid == LISTENER_OWNER && flags == PUTREF) =>
            {
                let bytes = params.arguments.read().0;
                assert_eq!(u16::from_le_bytes([bytes[0], bytes[1]]), VT_DISPATCH);
                let object = usize::from_le_bytes(bytes[8..16].try_into().unwrap()) as *mut c_void;
                std::mem::transmute::<usize, extern "C" fn(*mut c_void) -> u32>(slot(object, 1))(
                    object,
                );
                this.held.borrow_mut().push(object);
                0
            }
            // `Cell(row, column) = value`: the value comes first, then the indices last first.
            LISTENER_CELL if flags == PUT && params.count == 3 => {
                let (value, _) = listener_long(params.arguments);
                let (column, _) = listener_long(params.arguments.add(1));
                let (row, _) = listener_long(params.arguments.add(2));
                this.cells.borrow_mut().push((row, column, value));
                0
            }
            LISTENER_CELL if flags & GET != 0 && params.count == 2 => {
                let (column, _) = listener_long(params.arguments);
                let (row, _) = listener_long(params.arguments.add(1));
                let stored = this.cells.borrow();
                let value = stored
                    .iter()
                    .rev()
                    .find(|cell| (cell.0, cell.1) == (row, column))
                    .map_or(-1, |cell| cell.2);
                result.write(Variant::from_i32(value));
                0
            }
            // `Give(kind)`: a value of each kind an Automation member answers.
            LISTENER_GIVE if flags & (METHOD | GET) != 0 && params.count == 1 => {
                let (kind, _) = listener_long(params.arguments);
                result.write(match kind {
                    1 => Variant::empty(),
                    2 => Variant::null(),
                    3 => Variant::from_date_f64(2.0),
                    4 => Variant::from_currency_scaled_i64(12345),
                    5 => Variant::from_bool(true),
                    6 => Variant::from_f64(2.5),
                    7 => Variant::nothing(),
                    _ => Variant::from_error_code(0x800A_07DAu32 as i32),
                });
                0
            }
            // `Swap text, value, object`: three variables, each written through its reference.
            LISTENER_SWAP if flags & METHOD != 0 && params.count == 3 => {
                let target = |index: usize| {
                    let bytes = params.arguments.add(index).read().0;
                    assert_eq!(
                        u16::from_le_bytes([bytes[0], bytes[1]]),
                        VT_BYREF | VT_VARIANT
                    );
                    usize::from_le_bytes(bytes[8..16].try_into().unwrap()) as *mut Variant
                };
                // The arguments arrive last first.
                *target(2) = Variant::from_string("out");
                *target(1) = Variant::from_i32(9);
                *target(0) = Variant::from_object_ref(
                    calcvba_runtime::ObjectRef::from_raw_iunknown_addref(
                        ptr::from_ref(this).cast_mut().cast(),
                    )
                    .unwrap(),
                );
                0
            }
            // `Count2(, value)`: the omitted argument arrives as the missing-argument error.
            LISTENER_COUNT2 if flags & (METHOD | GET) != 0 && params.count == 2 => {
                let (value, _) = listener_long(params.arguments);
                let first = params.arguments.add(1).read().0;
                let missing = u16::from_le_bytes([first[0], first[1]]) == VT_ERROR
                    && u32::from_le_bytes(first[8..12].try_into().unwrap()) == DISP_E_PARAMNOTFOUND;
                result.write(Variant::from_i32(value + if missing { 1000 } else { 0 }));
                0
            }
            // The default member's put: `source(index) = value`.
            0 if flags == PUT && params.count == 2 => {
                let (value, _) = listener_long(params.arguments);
                let (index, _) = listener_long(params.arguments.add(1));
                this.cells.borrow_mut().push((0, index, value));
                0
            }
            // The default member read as the object's value.
            0 if flags & GET != 0 && params.count == 0 => {
                result.write(Variant::from_i32(77));
                0
            }
            // The default member.
            0 if flags & (METHOD | GET) != 0 && params.count == 1 => {
                let (value, _) = listener_long(params.arguments);
                result.write(Variant::from_i32(value + 1000));
                0
            }
            // `For Each` asks for the enumerator, as an IUnknown.
            DISPID_NEWENUM if flags & (METHOD | GET) != 0 && params.count == 0 => {
                let table = LISTENER_ITEMS_TABLE.get_or_init(|| {
                    [
                        items_query as *const () as usize,
                        items_add as *const () as usize,
                        items_release as *const () as usize,
                        items_next as *const () as usize,
                        items_unsupported as *const () as usize,
                        items_unsupported as *const () as usize,
                        items_unsupported as *const () as usize,
                    ]
                });
                let items = Box::into_raw(Box::new(ListenerItems {
                    table,
                    references: std::cell::Cell::new(1),
                    owner: this,
                    at: std::cell::Cell::new(0),
                }));
                this.enumerators.set(this.enumerators.get() + 1);
                let mut cell = Arg([0; 24]);
                cell.0[..2].copy_from_slice(&VT_UNKNOWN.to_le_bytes());
                cell.0[8..16].copy_from_slice(&(items as usize).to_le_bytes());
                result.cast::<Arg>().write(cell);
                0
            }
            LISTENER_FAIL => {
                (*exception).scode = 0x800A_0202u32 as i32;
                (*exception).source = BStr::from("Listener").into_raw_bstr();
                (*exception).description = BStr::from("listener failed").into_raw_bstr();
                DISP_E_EXCEPTION
            }
            _ => DISP_E_MEMBERNOTFOUND,
        }
    }
}

/// A member of the server calls an object of its client late bound (a method, a ByRef
/// argument, a property put and get, a named argument), that object calls the server back
/// while the member is still running, and the object's errors are the member's.
#[test]
fn com_library_calls_its_clients_objects_and_takes_their_calls_back() {
    let directory = Directory::new("callback");
    let server = build(&directory);
    let account = server.create("Account", &guid(IID_IDISPATCH)).unwrap();
    let listener = Listener::new(&server, account);
    let object = ptr::from_ref(&listener).cast_mut().cast::<c_void>();
    // Ask = source.Answer(question) + balance, and Answer = question * 100 + Value: the
    // balance is 10 both times.
    let asked = server
        .invoke(
            account,
            "Ask",
            METHOD | GET,
            vec![Arg::object(object), long(3)],
            &[],
        )
        .unwrap();
    assert_eq!(asked.as_i32(), Some(320));
    // SAFETY: Ask's dual-interface signature on a live object: the early-bound call too.
    unsafe {
        let ask = std::mem::transmute::<
            usize,
            extern "C" fn(*mut c_void, *mut c_void, i32, *mut i32) -> i32,
        >(slot(
            account,
            server.member("Account", "Ask", ComInvokeKind::Method),
        ));
        let mut answer = 0;
        assert_eq!(ask(account, object, 4, &mut answer), 0);
        assert_eq!(answer, 420);
    }
    assert_eq!(listener.seen.borrow().len(), 2);
    listener.seen.borrow_mut().clear();

    // Bump leaves 6 in the server's Long, Note comes back as it was put, and the named
    // argument reaches Answer's parameter.
    let probed = server
        .invoke(
            account,
            "Probe",
            METHOD | GET,
            vec![Arg::object(object)],
            &[],
        )
        .unwrap();
    assert_eq!(text(&probed), "posted:6:210");
    assert_eq!(*listener.note.borrow(), "posted");
    {
        let seen = listener.seen.borrow();
        assert_eq!(seen.len(), 4, "{seen:?}");
        assert!(
            seen[0].starts_with(&format!("id={LISTENER_BUMP} ")),
            "{seen:?}"
        );
        // A property put is DISPATCH_PROPERTYPUT with its value named DISPID_PROPERTYPUT.
        assert_eq!(
            seen[1],
            format!("id={LISTENER_NOTE} flags={PUT} arguments=1 named=[{DISPID_PROPERTYPUT}]")
        );
        // A value lookup asks for a property or a method in the one Invoke.
        assert_eq!(
            seen[2],
            format!(
                "id={LISTENER_NOTE} flags={} arguments=0 named=[]",
                METHOD | GET
            )
        );
        assert_eq!(
            seen[3],
            format!(
                "id={LISTENER_ANSWER} flags={} arguments=1 named=[0]",
                METHOD | GET
            )
        );
    }

    // The object's own error, and a member it does not have, are the server member's error.
    assert_eq!(
        server
            .invoke(account, "Refused", METHOD, vec![Arg::object(object)], &[])
            .unwrap_err(),
        Failure {
            status: DISP_E_EXCEPTION,
            scode: 0x800A_0202u32 as i32,
            source: "Listener".into(),
            description: "listener failed".into(),
            argument: u32::MAX,
        }
    );
    let unknown = server
        .invoke(account, "Unknown", METHOD, vec![Arg::object(object)], &[])
        .unwrap_err();
    assert_eq!(
        (unknown.status, unknown.scode, unknown.description.as_str()),
        (
            DISP_E_EXCEPTION,
            0x800A_01B6u32 as i32,
            "Object doesn't support this property or method"
        )
    );
    assert_eq!(
        listener.references.get(),
        1,
        "the server kept no reference to its client's object"
    );
    // SAFETY: the last reference, then the image's shutdown on its owning thread.
    unsafe {
        assert_eq!(release(account), 0);
        let shutdown =
            std::mem::transmute::<usize, extern "C" fn() -> i32>(server.export("CalcVbaShutdown"));
        assert_eq!(shutdown(), 0);
    }
}

#[test]
fn com_library_foreign_for_each_fetches_only_the_items_the_body_visits() {
    let directory = Directory::new("lazy-enumeration");
    let project = directory.0.join("Probe.basproj");
    std::fs::write(
        &project,
        r#"<Project Sdk="CalcVBA.Sdk/0.1.0">
  <PropertyGroup>
    <OutputType>ComLibrary</OutputType>
    <ProjectName>Probe</ProjectName>
  </PropertyGroup>
  <ItemGroup>
    <ClassModule Include="Account.cls"><Instancing>MultiUse</Instancing></ClassModule>
  </ItemGroup>
</Project>"#,
    )
    .unwrap();
    std::fs::write(
        directory.0.join("Account.cls"),
        r#"VERSION 1.0 CLASS
BEGIN
  MultiUse = -1
END
Attribute VB_Name = "Account"
Attribute VB_Creatable = True
Attribute VB_Exposed = True
Option Explicit
Public Function FirstValue(ByVal source As Object) As Long
    Dim item As Variant
    For Each item In source
        FirstValue = item
        Exit For
    Next
End Function

Public Function Total(ByVal source As Object) As Long
    Dim item As Variant
    For Each item In source
        Total = Total + item
    Next
End Function

Public Function Nested(ByVal source As Object) As Long
    Dim outer As Variant, inner As Variant
    For Each outer In source
        For Each inner In source
            Nested = Nested + inner
            Exit For
        Next
    Next
End Function
"#,
    )
    .unwrap();

    let server = build_project(&directory, project);
    let account = server.create("Account", &guid(IID_IDISPATCH)).unwrap();
    let listener = Listener::new(&server, account);
    listener.fail_on_fetch.set(Some(2));
    let object = ptr::from_ref(&listener).cast_mut().cast::<c_void>();
    let first = server
        .invoke(
            account,
            "FirstValue",
            METHOD | GET,
            vec![Arg::object(object)],
            &[],
        )
        .unwrap();
    assert_eq!(first.as_i32(), Some(LISTENER_ITEMS[0]));
    assert_eq!(listener.fetches.get(), 1);
    assert_eq!(listener.enumerators.get(), 0);

    listener.fetches.set(0);
    let failure = server
        .invoke(
            account,
            "Total",
            METHOD | GET,
            vec![Arg::object(object)],
            &[],
        )
        .unwrap_err();
    assert_eq!(failure.status, DISP_E_EXCEPTION);
    assert_eq!(failure.scode, 0x800A_0005u32 as i32);
    assert_eq!(listener.fetches.get(), 2);
    assert_eq!(listener.enumerators.get(), 0);
    assert_eq!(listener.references.get(), 1);

    // Exit For releases the inner enumerator before the outer loop fetches again.
    listener.fail_on_fetch.set(None);
    listener.live_at_fetch.borrow_mut().clear();
    let nested = server
        .invoke(
            account,
            "Nested",
            METHOD | GET,
            vec![Arg::object(object)],
            &[],
        )
        .unwrap();
    assert_eq!(nested.as_i32(), Some(3 * LISTENER_ITEMS[0]));
    assert_eq!(*listener.live_at_fetch.borrow(), [1, 2, 1, 2, 1, 2, 1]);
    assert_eq!(listener.enumerators.get(), 0);
    // SAFETY: release the account and shut down its image on the owning thread.
    unsafe {
        assert_eq!(release(account), 0);
        let shutdown =
            std::mem::transmute::<usize, extern "C" fn() -> i32>(server.export("CalcVbaShutdown"));
        assert_eq!(shutdown(), 0);
    }
}

/// `For Each` in a member of the server walks an object of its client through that object's
/// `_NewEnum` and `IEnumVARIANT`, and `source(4)` calls the object's default member.
#[test]
fn com_library_enumerates_its_clients_objects_and_calls_their_default_member() {
    let directory = Directory::new("enumerate");
    let server = build(&directory);
    let account = server.create("Account", &guid(IID_IDISPATCH)).unwrap();
    let listener = Listener::new(&server, account);
    let object = ptr::from_ref(&listener).cast_mut().cast::<c_void>();
    let total = server
        .invoke(
            account,
            "Total",
            METHOD | GET,
            vec![Arg::object(object)],
            &[],
        )
        .unwrap();
    assert_eq!(total.as_i32(), Some(LISTENER_ITEMS.iter().sum()));
    assert_eq!(
        *listener.seen.borrow(),
        [format!(
            "id={DISPID_NEWENUM} flags={} arguments=0 named=[]",
            METHOD | GET
        )]
    );
    assert_eq!(
        listener.enumerators.get(),
        0,
        "the enumerator is released when the loop is over"
    );
    listener.seen.borrow_mut().clear();

    let fourth = server
        .invoke(
            account,
            "Fourth",
            METHOD | GET,
            vec![Arg::object(object)],
            &[],
        )
        .unwrap();
    assert_eq!(fourth.as_i32(), Some(1004));
    assert_eq!(
        *listener.seen.borrow(),
        [format!("id=0 flags={} arguments=1 named=[]", METHOD | GET)]
    );
    assert_eq!(listener.references.get(), 1);
    // SAFETY: the last reference, then the image's shutdown on its owning thread.
    unsafe {
        assert_eq!(release(account), 0);
        let shutdown =
            std::mem::transmute::<usize, extern "C" fn() -> i32>(server.export("CalcVbaShutdown"));
        assert_eq!(shutdown(), 0);
    }
}

/// What an add-in does with the object its host hands it: calls through an object a member
/// answered, keeps the object across calls, hands it the server's own object as a property
/// and as an argument, puts indexed and default properties, and compares it.
#[test]
fn com_library_works_with_its_clients_object_as_an_add_in_does() {
    let directory = Directory::new("tour");
    let server = build(&directory);
    let account = server.create("Account", &guid(IID_IDISPATCH)).unwrap();
    let listener = Listener::new(&server, account);
    let object = ptr::from_ref(&listener).cast_mut().cast::<c_void>();
    let call = |name: &str, arguments: Vec<Arg>| {
        server.invoke(account, name, METHOD | GET, arguments, &[])
    };

    // source.Child.Answer(2): the object Child answered is called and released.
    let chained = call("Chain", vec![Arg::object(object)]).unwrap();
    assert_eq!(chained.as_i32(), Some(210));
    assert_eq!(listener.references.get(), 1);

    // Hold keeps the client's object in a field, and gives it the server's own object
    // twice: both arrive as the instance itself, each with a reference of the listener's.
    call("Hold", vec![Arg::object(object)]).unwrap();
    assert_eq!(
        listener.references.get(),
        2,
        "the field holds one reference"
    );
    assert_eq!(*listener.held.borrow(), [account, account]);
    {
        let seen = listener.seen.borrow();
        let last = &seen[seen.len() - 2..];
        assert_eq!(
            last,
            [
                format!(
                    "id={LISTENER_OWNER} flags={PUTREF} arguments=1 named=[{DISPID_PROPERTYPUT}]"
                ),
                format!(
                    "id={LISTENER_KEEP} flags={} arguments=1 named=[]",
                    METHOD | GET
                ),
            ]
        );
    }
    // A later call uses the kept object, then lets it go.
    let held = call("Held", vec![]).unwrap();
    assert_eq!(held.as_i32(), Some(510));
    assert_eq!(listener.references.get(), 1);
    listener.seen.borrow_mut().clear();

    // Indexed and default property puts, With, and Is.
    let cells = call("Cells", vec![Arg::object(object)]).unwrap();
    assert_eq!(text(&cells), "with:7:False:False");
    assert_eq!(*listener.cells.borrow(), [(2, 3, 7), (0, 4, 9)]);
    {
        let seen = listener.seen.borrow();
        assert_eq!(
            seen[..2],
            [
                format!("id={LISTENER_CELL} flags={PUT} arguments=3 named=[{DISPID_PROPERTYPUT}]"),
                format!("id=0 flags={PUT} arguments=2 named=[{DISPID_PROPERTYPUT}]"),
            ]
        );
    }
    // The listener has no type information, and it is an object that is there.
    let kind = call("Kind", vec![Arg::object(object)]).unwrap();
    assert_eq!(text(&kind), "Object");

    // Where a value is wanted, the object's default member is read for it.
    listener.seen.borrow_mut().clear();
    let plus = call("Plus", vec![Arg::object(object)]).unwrap();
    assert_eq!(plus.as_i32(), Some(78));
    assert_eq!(
        *listener.seen.borrow(),
        [format!("id=0 flags={} arguments=0 named=[]", METHOD | GET)]
    );
    // The same in a Variant that holds the object.
    let sum = call("Added", vec![Arg::object(object)]).unwrap();
    assert_eq!(sum.as_i32(), Some(78));
    // A conversion, a concatenation and a negation read it too.
    let converted = call("Text", vec![Arg::object(object)]).unwrap();
    assert_eq!(text(&converted), "77|77|77x|-77");
    // `Is` compares the objects themselves.
    let same = call("Alike", vec![Arg::object(object), Arg::object(object)]).unwrap();
    assert_eq!(same.as_bool(), Some(true));
    let other = call("Alike", vec![Arg::object(object), Arg::object(account)]).unwrap();
    assert_eq!(other.as_bool(), Some(false));
    let shown = call("Shown", vec![Arg::object(object)]).unwrap();
    assert_eq!(text(&shown), "Long:77");
    assert_eq!(listener.references.get(), 1);

    // SAFETY: the listener's two references to the account, the test's own, then shutdown.
    unsafe {
        for held in listener.held.borrow_mut().drain(..) {
            release(held);
        }
        assert_eq!(release(account), 0);
        let shutdown =
            std::mem::transmute::<usize, extern "C" fn() -> i32>(server.export("CalcVbaShutdown"));
        assert_eq!(shutdown(), 0);
    }
}

fn query(object: *mut c_void, iid: &Guid) -> (i32, *mut c_void) {
    let mut out = ptr::null_mut();
    // SAFETY: slot 0 of every COM interface is QueryInterface.
    let status = unsafe {
        std::mem::transmute::<usize, extern "C" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32>(
            slot(object, 0),
        )(object, iid, &mut out)
    };
    (status, out)
}

/// A VBA number or Boolean the way `CStr` prints it in these scripts.
fn shown(value: &Variant) -> String {
    match value.as_bool() {
        Some(true) => "True".into(),
        Some(false) => "False".into(),
        None => value.as_f64().expect("a number").to_string(),
    }
}

/// An interface a class `Implements` is a COM interface of its instances: `QueryInterface`
/// by the interface's IID gives a second vtable of the one object, whose entries are that
/// class's compiled `Interface_Member` procedures, early bound and through the interface's
/// own `IDispatch`.
#[test]
fn com_library_serves_implemented_interfaces_from_compiled_entries() {
    let directory = Directory::new("interfaces");
    let server = build(&directory);
    let iid = |class: &str| {
        guid(
            &server
                .descriptor
                .classes
                .iter()
                .find(|c| c.class_name == class)
                .unwrap()
                .default_interface_iid,
        )
    };
    let idl = std::fs::read_to_string(directory.0.join("out").join("CalcVbaLedger.idl")).unwrap();
    let coclass = &idl[idl.find("coclass Square").expect("the Square coclass")..];
    let coclass = &coclass[..coclass.find('}').unwrap()];
    assert!(
        coclass.contains("[default] interface ISquare;") && coclass.contains("interface IIShape;"),
        "{coclass}"
    );
    let shape = iid("IShape");
    let get = METHOD | GET;
    let square = server.create("Square", &guid(IID_IDISPATCH)).unwrap();
    let rectangle = server.create("Rectangle", &iid("Rectangle")).unwrap();
    assert_eq!(
        server.class_object(&server.clsid("IShape"), &guid(IID_ICLASSFACTORY)),
        Err(CLASS_E_CLASSNOTAVAILABLE),
        "an interface class has no instances of its own to give"
    );

    // One object, two vtables: every interface answers for the others, with one identity.
    let (status, square_shape) = query(square, &shape);
    assert_eq!(status, 0, "a Square is an IShape");
    assert_ne!(square_shape, square);
    let (status, rectangle_shape) = query(rectangle, &shape);
    assert_eq!(status, 0, "a Rectangle is an IShape");
    for (from, interface, expected) in [
        (square_shape, guid(IID_IUNKNOWN), square),
        (square_shape, guid(IID_IDISPATCH), square),
        (square_shape, iid("Square"), square),
        (square_shape, shape, square_shape),
        (square, shape, square_shape),
    ] {
        assert_eq!(query(from, &interface), (0, expected));
        // SAFETY: the reference QueryInterface added; the client still holds two.
        unsafe {
            assert_eq!(release(expected), 2);
        }
    }
    assert_eq!(query(square, &iid("Rectangle")).0, E_NOINTERFACE);
    assert_eq!(query(square_shape, &iid("Rectangle")).0, E_NOINTERFACE);
    assert_eq!(query(square, &iid("Account")).0, E_NOINTERFACE);

    // Early bound: the interface's slots hold each class's own compiled procedures.
    let member = |name: &str, kind| server.member("IShape", name, kind);
    let area = |face: *mut c_void| {
        // SAFETY: Area's dual-interface signature on a live interface pointer.
        unsafe {
            let entry = std::mem::transmute::<usize, extern "C" fn(*mut c_void, *mut f64) -> i32>(
                slot(face, member("Area", ComInvokeKind::Method)),
            );
            let mut value = 0.0;
            assert_eq!(entry(face, &mut value), 0);
            value
        }
    };
    assert_eq!(area(square_shape), 9.0);
    assert_eq!(area(rectangle_shape), 10.0);
    // SAFETY: each entry's dual-interface signature on a live interface pointer.
    unsafe {
        let grow = std::mem::transmute::<usize, extern "C" fn(*mut c_void, f64, *mut f64) -> i32>(
            slot(square_shape, member("Grow", ComInvokeKind::Method)),
        );
        let mut grown = 0.0;
        assert_eq!(grow(square_shape, 2.0, &mut grown), 0);
        assert_eq!(grown, 36.0);
        let label = std::mem::transmute::<usize, extern "C" fn(*mut c_void, *mut *mut u16) -> i32>(
            slot(square_shape, member("Label", ComInvokeKind::PropertyGet)),
        );
        let mut text = ptr::null_mut();
        assert_eq!(label(square_shape, &mut text), 0);
        assert_eq!(server.free_bstr(text), "square 6");
        let rename = std::mem::transmute::<usize, extern "C" fn(*mut c_void, *mut u16) -> i32>(
            slot(rectangle_shape, member("Label", ComInvokeKind::PropertyPut)),
        );
        let input = BStr::from("box").into_raw_bstr();
        assert_eq!(rename(rectangle_shape, input), 0);
        drop(BStr::from_raw_bstr(input));
        // An interface parameter takes the object by any of its interface pointers.
        let larger = std::mem::transmute::<
            usize,
            extern "C" fn(*mut c_void, *mut c_void, *mut i16) -> i32,
        >(slot(square_shape, member("Larger", ComInvokeKind::Method)));
        let mut answer = 1;
        assert_eq!(larger(square_shape, rectangle, &mut answer), 0);
        assert_eq!(answer, -1, "36 > 10");
        assert_eq!(larger(square_shape, rectangle_shape, &mut answer), 0);
        assert_eq!(answer, -1);
        assert_eq!(larger(square_shape, square_shape, &mut answer), 0);
        assert_eq!(answer, 0);
    }
    // What the interface changed is the object's own state.
    assert_eq!(
        server
            .invoke(square, "Side", get, vec![], &[])
            .unwrap()
            .as_f64(),
        Some(6.0)
    );

    // Late bound: an interface pointer's IDispatch has the interface's members, the class's
    // pointer has the class's, and neither has the Private implementations.
    let call = |object: *mut c_void, name: &str, arguments: Vec<Arg>| {
        server.invoke(object, name, get, arguments, &[])
    };
    assert_eq!(
        call(square_shape, "Area", vec![]).unwrap().as_f64(),
        Some(36.0)
    );
    assert_eq!(
        text(&call(rectangle_shape, "Label", vec![]).unwrap()),
        "box 2x5"
    );
    server
        .invoke(square_shape, "Label", PUT, vec![string("tile")], &[-3])
        .unwrap();
    assert_eq!(
        text(&call(square_shape, "Label", vec![]).unwrap()),
        "tile 6"
    );
    assert_eq!(
        call(rectangle_shape, "Larger", vec![Arg::object(square_shape)])
            .unwrap()
            .as_bool(),
        Some(false)
    );
    assert_eq!(
        call(rectangle_shape, "Grow", vec![string("4")])
            .unwrap()
            .as_f64(),
        Some(40.0),
        "an argument converts to the parameter's type"
    );
    let failure = call(rectangle_shape, "Grow", vec![string("x")]).unwrap_err();
    assert_eq!(
        (failure.status, failure.scode, failure.description.as_str()),
        (DISP_E_EXCEPTION, 0x800A_000Du32 as i32, "Type mismatch")
    );
    for (object, name) in [
        (square, "Area"),
        (square, "IShape_Area"),
        (square_shape, "Side"),
        (square_shape, "IShape_Area"),
    ] {
        assert_eq!(
            server.dispid(object, &[name]).0,
            DISP_E_UNKNOWNNAME,
            "{name}"
        );
    }
    // To Is, an interface pointer is its object.
    for (other, same) in [
        (square_shape, true),
        (square, true),
        (rectangle_shape, false),
    ] {
        assert_eq!(
            call(square, "Same", vec![Arg::object(other)])
                .unwrap()
                .as_bool(),
            Some(same)
        );
    }
    // A member typed as the interface returns the object; the client asks it for IShape.
    let returned = call(square, "Shape", vec![]).unwrap();
    assert_eq!(query(pointer(&returned), &shape), (0, square_shape));
    // SAFETY: the reference QueryInterface added.
    unsafe {
        release(square_shape);
    }
    drop(returned);

    // An interface pointer holds the object: the last Release of any of them ends it.
    assert_eq!(server.can_unload(), 1);
    // SAFETY: the client's references: two on each object.
    unsafe {
        assert_eq!(release(square), 1);
        assert_eq!(
            area(square_shape),
            36.0,
            "the interface pointer keeps the object"
        );
        assert_eq!(release(square_shape), 0);
        assert_eq!(release(rectangle_shape), 1);
        assert_eq!(release(rectangle), 0);
    }
    assert_eq!(server.can_unload(), 0);
    // SAFETY: the owning thread shuts the image down before it unloads.
    unsafe {
        let shutdown =
            std::mem::transmute::<usize, extern "C" fn() -> i32>(server.export("CalcVbaShutdown"));
        assert_eq!(shutdown(), 0);
    }
}

/// The procedures behind an interface are the ones VM3 and the JIT run for a variable typed
/// as the interface: one script, in VBA on both engines and through the interface pointers
/// of the compiled server, gives one answer.
#[test]
fn com_library_interface_members_agree_with_vm3_and_jit() {
    let directory = Directory::new("faces");
    for file in ["IShape.cls", "Square.cls", "Rectangle.cls"] {
        std::fs::copy(fixture().join(file), directory.0.join(file)).unwrap();
    }
    std::fs::write(
        directory.0.join("Probe.bas"),
        r#"Attribute VB_Name = "Probe"
Option Explicit
Public observed As String
Public Sub Main()
    Dim sq As Square, re As Rectangle, a As IShape, b As IShape
    Dim result As String
    Set sq = New Square
    Set re = New Rectangle
    Set a = sq
    Set b = re
    result = CStr(a.Area()) & ":" & CStr(b.Area())
    result = result & ":" & CStr(a.Grow(2)) & ":" & CStr(sq.Side)
    b.Label = "box"
    result = result & ":" & a.Label & ":" & b.Label
    result = result & ":" & CStr(a.Larger(b)) & ":" & CStr(b.Larger(a))
    re.Width = 10
    result = result & ":" & CStr(b.Area()) & ":" & CStr(b.Larger(sq.Shape()))
    result = result & ":" & CStr(sq.Shape().Grow(0.5)) & ":" & CStr(re.Height)
    result = result & ":" & CStr(sq.Same(a)) & ":" & CStr(sq.Same(b))
    observed = result
End Sub
"#,
    )
    .unwrap();
    let project = directory.0.join("Probe.basproj");
    std::fs::write(
        &project,
        r#"<Project><PropertyGroup><OutputType>Exe</OutputType><ProjectName>ShapeProbe</ProjectName></PropertyGroup><ItemGroup><Module Include="Probe.bas"/><ClassModule Include="IShape.cls"/><ClassModule Include="Square.cls"/><ClassModule Include="Rectangle.cls"/></ItemGroup></Project>"#,
    )
    .unwrap();
    let closure = calcvba_project::load_project_closure(&project).unwrap();
    let mut engines = Vec::new();
    for config in [HostConfig::vm3(), HostConfig::jit()] {
        let values = Engine::new(config)
            .execute_manifest_with_variant_snapshot(closure.last().unwrap())
            .unwrap();
        engines.push(
            values
                .iter()
                .filter_map(|value| value.as_bstr())
                .map(|value| value.to_string())
                .find(|value| value.contains(':'))
                .expect("the probe's result"),
        );
    }

    let server = build(&directory);
    let shape = guid(
        &server
            .descriptor
            .classes
            .iter()
            .find(|c| c.class_name == "IShape")
            .unwrap()
            .default_interface_iid,
    );
    let get = METHOD | GET;
    let call = |object: *mut c_void, name: &str, arguments: Vec<Arg>| {
        server.invoke(object, name, get, arguments, &[]).unwrap()
    };
    let sq = server.create("Square", &guid(IID_IDISPATCH)).unwrap();
    let re = server.create("Rectangle", &guid(IID_IDISPATCH)).unwrap();
    let (a, b) = (query(sq, &shape).1, query(re, &shape).1);
    assert!(
        !a.is_null() && !b.is_null(),
        "both classes implement IShape"
    );
    let double = |value: f64| Arg::value(Variant::from_f64(value));
    let mut result = format!(
        "{}:{}",
        shown(&call(a, "Area", vec![])),
        shown(&call(b, "Area", vec![]))
    );
    result += &format!(
        ":{}:{}",
        shown(&call(a, "Grow", vec![double(2.0)])),
        shown(&call(sq, "Side", vec![]))
    );
    server
        .invoke(b, "Label", PUT, vec![string("box")], &[-3])
        .unwrap();
    result += &format!(
        ":{}:{}",
        text(&call(a, "Label", vec![])),
        text(&call(b, "Label", vec![]))
    );
    result += &format!(
        ":{}:{}",
        shown(&call(a, "Larger", vec![Arg::object(b)])),
        shown(&call(b, "Larger", vec![Arg::object(a)]))
    );
    server
        .invoke(re, "Width", PUT, vec![double(10.0)], &[-3])
        .unwrap();
    let returned = call(sq, "Shape", vec![]);
    result += &format!(
        ":{}:{}",
        shown(&call(b, "Area", vec![])),
        shown(&call(b, "Larger", vec![Arg::object(pointer(&returned))]))
    );
    let (status, again) = query(pointer(&returned), &shape);
    assert_eq!((status, again), (0, a));
    result += &format!(
        ":{}:{}",
        shown(&call(again, "Grow", vec![double(0.5)])),
        shown(&call(re, "Height", vec![]))
    );
    drop(returned);
    result += &format!(
        ":{}:{}",
        shown(&call(sq, "Same", vec![Arg::object(a)])),
        shown(&call(sq, "Same", vec![Arg::object(b)]))
    );
    assert_eq!(engines, [result.clone(), result.clone()]);
    assert_eq!(
        result,
        "9:10:36:6:square 6:box 2x5:True:False:50:True:9:5:True:False"
    );
    // SAFETY: the client's references: three on the Square, two on the Rectangle.
    unsafe {
        assert_eq!(release(again), 2);
        assert_eq!(release(a), 1);
        assert_eq!(release(sq), 0);
        assert_eq!(release(b), 1);
        assert_eq!(release(re), 0);
    }
    assert_eq!(server.can_unload(), 0);
    // SAFETY: the owning thread shuts the image down before it unloads.
    unsafe {
        let shutdown =
            std::mem::transmute::<usize, extern "C" fn() -> i32>(server.export("CalcVbaShutdown"));
        assert_eq!(shutdown(), 0);
    }
}

fn slot_address(object: *mut c_void, index: usize) -> usize {
    // SAFETY: a live COM interface pointer.
    unsafe { slot(object, index) }
}

/// The class bodies behind the COM server are the bodies VM3 and the JIT run: one script,
/// in VBA on both engines and through COM against the compiled server, gives one answer.
#[test]
fn com_library_members_agree_with_vm3_and_jit() {
    let directory = Directory::new("agree");
    for file in ["Account.cls", "Entry.cls", "Totals.bas"] {
        std::fs::copy(fixture().join(file), directory.0.join(file)).unwrap();
    }
    std::fs::write(
        directory.0.join("Probe.bas"),
        r#"Attribute VB_Name = "Probe"
Option Explicit
Public observed As String
Public Sub Main()
    Dim first As Account, second As Account
    Dim value As Long, result As String, name As String
    Set first = New Account
    Set second = New Account
    result = CStr(first.Add(2, 3)) & ":" & CStr(second.Value)
    first.Value = 41
    value = 7
    result = result & ":" & CStr(first.Exchange(value)) & ":" & CStr(value) & ":" & first.Echo("hello")
    name = "main"
    first.Rename name
    result = result & ":" & name & ":" & CStr(first.Flag(True)) & ":" & CStr(first.Ratio(1, 4))
    result = result & ":" & first.Describe() & ":" & first.Describe(2.5)
    result = result & ":" & CStr(first.OpenCount())
    Set second = Nothing
    result = result & ":" & CStr(first.OpenCount())
    On Error Resume Next
    value = first.Fail()
    result = result & ":" & CStr(Err.Number) & ":" & Err.Description
    Err.Clear
    value = first.Ratio(1, 0)
    result = result & ":" & CStr(Err.Number)
    On Error GoTo 0
    Dim late As Object
    Set late = first
    result = result & ":" & late.Echo("late") & ":" & CStr(late.Add("4", 2.5))
    Dim entry As Entry
    Set entry = first.Post(7)
    result = result & ":" & CStr(entry.Amount) & ":" & CStr(entry.Owner Is first) & ":" & CStr(first.Same(first.Self()))
    result = result & ":" & CStr(first.Sum(entry.Owner)) & ":" & TypeName(first.Pick(True)) & ":" & CStr(first.Pick(False))
    Dim other As Object
    Set other = entry
    On Error Resume Next
    value = first.Sum(other)
    result = result & ":" & CStr(Err.Number)
    On Error GoTo 0
    result = result & ":" & first.Unset()
    Dim third As Account, fourth As Account
    Set third = New Account
    Set fourth = New Account
    result = result & ":" & third.Relay(fourth, 5)
    observed = result
End Sub
"#,
    )
    .unwrap();
    let project = directory.0.join("Probe.basproj");
    std::fs::write(
        &project,
        r#"<Project><PropertyGroup><OutputType>Exe</OutputType><ProjectName>LedgerProbe</ProjectName></PropertyGroup><ItemGroup><Module Include="Probe.bas"/><Module Include="Totals.bas"/><ClassModule Include="Account.cls"/><ClassModule Include="Entry.cls"/></ItemGroup></Project>"#,
    )
    .unwrap();
    let closure = calcvba_project::load_project_closure(&project).unwrap();
    let mut engines = Vec::new();
    for config in [HostConfig::vm3(), HostConfig::jit()] {
        let values = Engine::new(config)
            .execute_manifest_with_variant_snapshot(closure.last().unwrap())
            .unwrap();
        engines.push(
            values
                .iter()
                .filter_map(|value| value.as_bstr())
                .map(|value| value.to_string())
                .find(|value| value.contains(':'))
                .expect("the probe's result"),
        );
    }

    let server = build(&directory);
    let first = server.create("Account", &guid(IID_IDISPATCH)).unwrap();
    let second = server.create("Account", &guid(IID_IDISPATCH)).unwrap();
    let call = |object: *mut c_void, name: &str, flags: u16, arguments: Vec<Arg>| {
        let named: &[i32] = if flags == PUT { &[-3] } else { &[] };
        server.invoke(object, name, flags, arguments, named)
    };
    let get = METHOD | GET;
    let mut result = format!(
        "{}:{}",
        call(first, "Add", get, vec![long(2), long(3)])
            .unwrap()
            .as_i32()
            .unwrap(),
        call(second, "Value", get, vec![])
            .unwrap()
            .as_i32()
            .unwrap()
    );
    call(first, "Value", PUT, vec![long(41)]).unwrap();
    let mut value = 7i32;
    let old = call(first, "Exchange", get, vec![Arg::by_ref(VT_I4, &mut value)]).unwrap();
    result += &format!(
        ":{}:{value}:{}",
        old.as_i32().unwrap(),
        text(&call(first, "Echo", get, vec![string("hello")]).unwrap())
    );
    let mut name = Variant::from_string("main");
    call(
        first,
        "Rename",
        METHOD,
        vec![Arg::by_ref(VT_VARIANT, &mut name)],
    )
    .unwrap();
    let flag = call(
        first,
        "Flag",
        get,
        vec![Arg::value(Variant::from_bool(true))],
    )
    .unwrap()
    .as_bool()
    .unwrap();
    result += &format!(
        ":{}:{}:{}",
        text(&name),
        if flag { "True" } else { "False" },
        call(first, "Ratio", get, vec![long(1), long(4)])
            .unwrap()
            .as_f64()
            .unwrap()
    );
    result += &format!(
        ":{}:{}",
        text(&call(first, "Describe", get, vec![]).unwrap()),
        text(
            &call(
                first,
                "Describe",
                get,
                vec![Arg::value(Variant::from_f64(2.5))]
            )
            .unwrap()
        )
    );
    let open = |object| {
        call(object, "OpenCount", get, vec![])
            .unwrap()
            .as_i32()
            .unwrap()
    };
    result += &format!(":{}", open(first));
    // SAFETY: the one reference of the second instance.
    unsafe {
        assert_eq!(release(second), 0);
    }
    result += &format!(":{}", open(first));
    let failure = call(first, "Fail", get, vec![]).unwrap_err();
    result += &format!(":{}:{}", failure.scode & 0xFFFF, failure.description);
    let failure = call(first, "Ratio", get, vec![long(1), long(0)]).unwrap_err();
    result += &format!(":{}", failure.scode & 0xFFFF);
    result += &format!(
        ":{}:{}",
        text(&call(first, "Echo", get, vec![string("late")]).unwrap()),
        call(
            first,
            "Add",
            get,
            vec![string("4"), Arg::value(Variant::from_f64(2.5))]
        )
        .unwrap()
        .as_i32()
        .unwrap()
    );
    let truth = |value: bool| if value { "True" } else { "False" };
    let posted = call(first, "Post", get, vec![long(7)]).unwrap();
    let entry = pointer(&posted);
    let owner = call(entry, "Owner", get, vec![]).unwrap();
    let me = call(first, "Self", get, vec![]).unwrap();
    result += &format!(
        ":{}:{}:{}",
        call(entry, "Amount", get, vec![])
            .unwrap()
            .as_i32()
            .unwrap(),
        truth(pointer(&owner) == first),
        truth(
            call(first, "Same", get, vec![Arg::object(pointer(&me))])
                .unwrap()
                .as_bool()
                .unwrap()
        )
    );
    let picked = call(
        first,
        "Pick",
        get,
        vec![Arg::value(Variant::from_bool(true))],
    )
    .unwrap();
    result += &format!(
        ":{}:{}:{}",
        call(first, "Sum", get, vec![Arg::object(pointer(&owner))])
            .unwrap()
            .as_i32()
            .unwrap(),
        // The object in the Variant is the Account.
        if pointer(&picked) == first {
            "Account"
        } else {
            "?"
        },
        call(
            first,
            "Pick",
            get,
            vec![Arg::value(Variant::from_bool(false))]
        )
        .unwrap()
        .as_i32()
        .unwrap()
    );
    // An Entry where the parameter is typed as Account.
    let failure = call(first, "Sum", get, vec![Arg::object(entry)]).unwrap_err();
    result += &format!(":{}", failure.scode & 0xFFFF);
    // Nothing in each operator and conversion: arithmetic says 13, everything else 91.
    result += &format!(":{}", text(&call(first, "Unset", get, vec![]).unwrap()));
    // One Account works with another one late bound.
    let third = server.create("Account", &guid(IID_IDISPATCH)).unwrap();
    let fourth = server.create("Account", &guid(IID_IDISPATCH)).unwrap();
    let relayed = call(third, "Relay", get, vec![Arg::object(fourth), long(5)]).unwrap();
    result += &format!(":{}", text(&relayed));
    // SAFETY: the one reference of each.
    unsafe {
        assert_eq!(release(third), 0);
        assert_eq!(release(fourth), 0);
    }
    drop((posted, owner, me, picked));
    // SAFETY: the last reference, then the image's shutdown on its owning thread.
    unsafe {
        assert_eq!(release(first), 0);
        assert_eq!(
            std::mem::transmute::<usize, extern "C" fn() -> i32>(server.export("CalcVbaShutdown"))(
            ),
            0
        );
    }
    assert_eq!(
        result,
        "15:10:7:41:hello:42:MAIN!:False:0.25:none:Double:2.5:2:1:513:compiled failure:11:late:42:48:7:True:True:110:Account:55:438:13:13:13:13:13:13:13|91:91|91:91|91:91:91:91|91:91:91:91:91|91:13:13:91:relay:10:16:5:True:1,two,3.5,3:2:none"
    );
    assert_eq!(engines, [result.clone(), result]);
}

/// What a client's member answers and takes: a value of each kind, a failure the member
/// handles itself, the object kept in a Collection and an array, variables written through
/// their references, and an omitted argument.
#[test]
fn com_library_takes_what_its_clients_object_answers() {
    let directory = Directory::new("answers");
    let server = build(&directory);
    let account = server.create("Account", &guid(IID_IDISPATCH)).unwrap();
    let listener = Listener::new(&server, account);
    let object = ptr::from_ref(&listener).cast_mut().cast::<c_void>();
    let call = |name: &str| {
        let answer = server
            .invoke(account, name, METHOD | GET, vec![Arg::object(object)], &[])
            .unwrap();
        text(&answer)
    };
    // Empty, Null, a Date, a Currency, a Boolean, a Double, Nothing and an error value.
    assert_eq!(
        call("Given"),
        "Empty:Null:Date:Currency1.2345:BooleanTrue:Double2.5:True:ErrorTrue"
    );
    // The object's failure is the member's Err; after it the object answers again.
    assert_eq!(call("Caught"), "514:Listener:listener failed|210:0");
    // In a Collection and an array; ByRef String, Variant and Object variables; `(, 5)`.
    assert_eq!(call("Stored"), "110,110,310,True,True|out:Long9:True|1005");
    assert_eq!(listener.references.get(), 1);
    // SAFETY: the test's reference, then shutdown on the owning thread.
    unsafe {
        assert_eq!(release(account), 0);
        let shutdown =
            std::mem::transmute::<usize, extern "C" fn() -> i32>(server.export("CalcVbaShutdown"));
        assert_eq!(shutdown(), 0);
    }
}

/// Two compiled libraries in one process: a member of one works with an object of the other
/// as with any client's object, late bound on that object's own `IDispatch`. A string, an
/// object and an array one image made are used, and freed, by the other.
#[test]
fn com_library_works_with_another_compiled_librarys_objects() {
    let one = Directory::new("pair-one");
    let two = Directory::new("pair-two");
    let first = build(&one);
    let second = build(&two);
    // Two images, each with its own runtime: an object of one is a foreign object to the other.
    assert_ne!(
        first.export("DllGetClassObject"),
        second.export("DllGetClassObject")
    );
    let account = first.create("Account", &guid(IID_IDISPATCH)).unwrap();
    let peer = second.create("Account", &guid(IID_IDISPATCH)).unwrap();
    let relayed = first
        .invoke(
            account,
            "Relay",
            METHOD | GET,
            vec![Arg::object(peer), long(5)],
            &[],
        )
        .unwrap();
    // What VM3, the JIT and one image alone answer (the agreement test).
    assert_eq!(text(&relayed), "relay:10:16:5:True:1,two,3.5,3:2:none");
    // The peer's state changed in its own image, and the first image's did not.
    let value = |server: &Server, object| {
        server
            .invoke(object, "Value", METHOD | GET, vec![], &[])
            .unwrap()
            .as_i32()
    };
    assert_eq!(value(&second, peer), Some(16));
    assert_eq!(value(&first, account), Some(10));
    // SAFETY: the one reference of each, then each image's shutdown on its owning thread.
    unsafe {
        assert_eq!(release(account), 0);
        assert_eq!(release(peer), 0);
        for server in [&first, &second] {
            let shutdown = std::mem::transmute::<usize, extern "C" fn() -> i32>(
                server.export("CalcVbaShutdown"),
            );
            assert_eq!(shutdown(), 0);
        }
    }
}

#[test]
fn com_library_refuses_what_it_cannot_serve() {
    let directory = Directory::new("refused");
    let write = |project: &str, class: &str| {
        std::fs::write(directory.0.join("Thing.cls"), class).unwrap();
        let path = directory.0.join("Refused.basproj");
        std::fs::write(&path, project).unwrap();
        build_native_com_library(&NativeLibraryBuildOptions {
            project_path: path,
            out_dir: directory.0.join("out"),
            template_path: None,
        })
        .unwrap_err()
        .to_string()
    };
    let class = "VERSION 1.0 CLASS\nBEGIN\n  MultiUse = -1\nEND\nAttribute VB_Name = \"Thing\"\nAttribute VB_Creatable = True\nAttribute VB_Exposed = True\nOption Explicit\n";
    let project = |output: &str| {
        format!(
            "<Project><PropertyGroup><OutputType>{output}</OutputType><ProjectName>Refused</ProjectName></PropertyGroup><ItemGroup><ClassModule Include=\"Thing.cls\"><Instancing>MultiUse</Instancing></ClassModule></ItemGroup></Project>"
        )
    };
    let refused = write(
        &project("ComLibrary"),
        &format!(
            "{class}Public Function Pick(ByVal a As Long, Optional ByVal b As Long) As Long\nEnd Function\n"
        ),
    );
    assert!(
        refused.contains("ComLibrary Thing.Pick: Optional parameter 1 is not a Variant"),
        "{refused}"
    );
    let refused = write(
        &project("ComLibrary"),
        &format!("{class}Public Event Changed()\nPublic Sub Touch()\nEnd Sub\n"),
    );
    assert!(
        refused.contains("ComLibrary class Thing: exported events"),
        "{refused}"
    );
    let refused = write(
        &project("NativeLibrary"),
        &format!("{class}Public Sub Touch()\nEnd Sub\n"),
    );
    assert!(
        refused.contains("ComLibrary requires OutputType=ComLibrary"),
        "{refused}"
    );
    assert!(!directory.0.join("out").exists());
}
