//! The type libraries projects compile against, kept between edits. An analysis asks for each
//! type it can reach, 275 times for Excel, and a registered library is read again for each: that
//! takes seconds after every edit.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use calcvba_com::{
    ComInterfaceIid, TypeLibAppObject, TypeLibConstantMetadata, TypeLibMetadataBlob,
    TypeLibResolveRequest, TypeLibResolvedIdentity, authorize_native_com,
};
use calcvba_symbol::{CatalogTypeLibResolver, DictionarySource, TypeLibResolver};

use crate::SharedTypeLibResolver;

/// How long a library counts as unchanged before its registration and file are looked at again.
const RECHECK_AFTER: Duration = Duration::from_secs(1);

/// The registered libraries and those the engine describes, one cache for the process.
pub(crate) fn installed() -> SharedTypeLibResolver {
    static INSTALLED: OnceLock<Arc<CachedTypeLibraries>> = OnceLock::new();
    INSTALLED
        .get_or_init(|| {
            Arc::new(CachedTypeLibraries::new(
                Arc::new(CatalogTypeLibResolver),
                registered,
                RECHECK_AFTER,
            ))
        })
        .clone()
}

/// What a reference stands for now. A library is read again when this differs from before.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Registered {
    pub identity: TypeLibResolvedIdentity,
    /// None for a library the engine describes.
    pub file: Option<FileStamp>,
}

/// A file, and what changes when it is replaced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileStamp {
    path: PathBuf,
    modified: Option<SystemTime>,
    size: u64,
}

impl FileStamp {
    pub fn of(path: &Path) -> Option<Self> {
        let file = std::fs::metadata(path).ok()?;
        Some(Self {
            path: path.to_path_buf(),
            modified: file.modified().ok(),
            size: file.len(),
        })
    }
}

type Look = dyn Fn(&TypeLibResolveRequest) -> Option<Registered> + Send + Sync;

/// What `inner` reads, kept until the library changes. Its answers are the same.
pub struct CachedTypeLibraries {
    inner: SharedTypeLibResolver,
    look: Box<Look>,
    recheck_after: Duration,
    /// By the request for the whole library.
    libraries: Mutex<HashMap<Key, Library>>,
}

/// A request's name, file, id, version and language, as written: an answer repeats them.
type Key = (
    String,
    Option<String>,
    Option<String>,
    Option<u16>,
    Option<u16>,
    Option<u32>,
);

struct Library {
    registered: Arc<Registered>,
    checked: Instant,
    whole: Vec<Arc<Whole>>,
    /// By type; none for the library itself.
    types: HashMap<Option<String>, Kept>,
}

/// What each answer repeats of the whole library: kept once.
#[derive(PartialEq, Eq)]
struct Whole {
    constants: Arc<[TypeLibConstantMetadata]>,
    coclass_names: Vec<String>,
    enum_type_names: Vec<String>,
    coclass_prog_ids: Vec<(String, String)>,
    app_objects: Vec<TypeLibAppObject>,
}

#[derive(Clone)]
struct Kept {
    /// Without what is in `whole`.
    own: Arc<TypeLibMetadataBlob>,
    whole: Arc<Whole>,
    iid: Option<ComInterfaceIid>,
}

impl Kept {
    fn blob(&self) -> TypeLibMetadataBlob {
        TypeLibMetadataBlob {
            constants: self.whole.constants.clone(),
            coclass_names: self.whole.coclass_names.clone(),
            enum_type_names: self.whole.enum_type_names.clone(),
            coclass_prog_ids: self.whole.coclass_prog_ids.clone(),
            app_objects: self.whole.app_objects.clone(),
            ..(*self.own).clone()
        }
    }
}

impl CachedTypeLibraries {
    /// `look` says what a library's request stands for now; it is asked again after
    /// `recheck_after`.
    pub fn new(
        inner: SharedTypeLibResolver,
        look: impl Fn(&TypeLibResolveRequest) -> Option<Registered> + Send + Sync + 'static,
        recheck_after: Duration,
    ) -> Self {
        Self {
            inner,
            look: Box::new(look),
            recheck_after,
            libraries: Mutex::default(),
        }
    }

    /// The library `request` is for as it is now, with what was read of an older one dropped.
    /// Nothing is read under the lock, so one client does not wait for another's library.
    fn current(&self, request: &TypeLibResolveRequest) -> Option<Arc<Registered>> {
        let key = key(request);
        if let Some(library) = locked(&self.libraries).get(&key)
            && library.checked.elapsed() < self.recheck_after
        {
            return Some(library.registered.clone());
        }
        let checked = Instant::now();
        let now = (self.look)(&TypeLibResolveRequest {
            requested_coclass: None,
            ..request.clone()
        });
        let mut libraries = locked(&self.libraries);
        let Some(now) = now else {
            libraries.remove(&key);
            return None;
        };
        if let Some(library) = libraries.get_mut(&key)
            && *library.registered == now
        {
            library.checked = checked;
            return Some(library.registered.clone());
        }
        let registered = Arc::new(now);
        libraries.insert(
            key,
            Library {
                registered: registered.clone(),
                checked,
                whole: Vec::new(),
                types: HashMap::new(),
            },
        );
        Some(registered)
    }

    fn kept(&self, request: &TypeLibResolveRequest, current: &Arc<Registered>) -> Option<Kept> {
        let libraries = locked(&self.libraries);
        let library = libraries.get(&key(request))?;
        Arc::ptr_eq(&library.registered, current)
            .then(|| library.types.get(&request.requested_coclass).cloned())?
    }

    fn keep(
        &self,
        request: &TypeLibResolveRequest,
        current: &Arc<Registered>,
        blob: &TypeLibMetadataBlob,
    ) {
        let mut own = blob.clone();
        let whole = Whole {
            constants: std::mem::take(&mut own.constants),
            coclass_names: std::mem::take(&mut own.coclass_names),
            enum_type_names: std::mem::take(&mut own.enum_type_names),
            coclass_prog_ids: std::mem::take(&mut own.coclass_prog_ids),
            app_objects: std::mem::take(&mut own.app_objects),
        };
        let mut libraries = locked(&self.libraries);
        let Some(library) = libraries.get_mut(&key(request)) else {
            return;
        };
        // Read from a library that has changed since.
        if !Arc::ptr_eq(&library.registered, current) {
            return;
        }
        let whole = match library.whole.iter().find(|known| ***known == whole) {
            Some(known) => known.clone(),
            None => {
                let whole = Arc::new(whole);
                library.whole.push(whole.clone());
                whole
            }
        };
        let kept = Kept {
            own: Arc::new(own),
            whole,
            iid: None,
        };
        library
            .types
            .insert(request.requested_coclass.clone(), kept);
    }
}

impl TypeLibResolver for CachedTypeLibraries {
    fn resolve(&self, request: &TypeLibResolveRequest) -> Option<TypeLibMetadataBlob> {
        // Without an id each type is looked up by its own ProgID, in whichever library has it.
        if request.libid_hint.is_none() || !permitted(request) {
            return self.inner.resolve(request);
        }
        let Some(current) = self.current(request) else {
            return self.inner.resolve(request);
        };
        if let Some(kept) = self.kept(request, &current) {
            return Some(kept.blob());
        }
        let blob = self.inner.resolve(request)?;
        // A library that could not be read has nothing in it: the next request tries again.
        let read = !(blob.coclass_names.is_empty()
            && blob.constants.is_empty()
            && blob.members.is_empty()
            && blob.events.is_empty());
        if read {
            self.keep(request, &current, &blob);
        }
        Some(blob)
    }

    fn dictionary_source(&self) -> DictionarySource {
        self.inner.dictionary_source()
    }

    fn interface_iid(
        &self,
        request: &TypeLibResolveRequest,
        blob: &TypeLibMetadataBlob,
    ) -> Option<ComInterfaceIid> {
        // Only an interface with events alone is read for this.
        let reads = blob.members.is_empty() && !blob.events.is_empty();
        if !reads || request.libid_hint.is_none() || !permitted(request) {
            return self.inner.interface_iid(request, blob);
        }
        let current = self.current(request);
        let kept = current
            .as_ref()
            .and_then(|current| self.kept(request, current));
        if let Some(iid) = kept.and_then(|kept| kept.iid) {
            return Some(iid);
        }
        let iid = self.inner.interface_iid(request, blob);
        if let (Some(iid), Some(current)) = (iid, current)
            && let Some(library) = locked(&self.libraries).get_mut(&key(request))
            && Arc::ptr_eq(&library.registered, &current)
            && let Some(kept) = library.types.get_mut(&request.requested_coclass)
        {
            kept.iid = Some(iid);
        }
        iid
    }
}

/// Whether this thread's policy lets the library be read. One that does not gets what the
/// engine describes, which is neither kept nor answered from what others read.
fn permitted(request: &TypeLibResolveRequest) -> bool {
    let name = request
        .importlib_hint
        .as_deref()
        .unwrap_or(&request.reference_name);
    ["typelib.resolve", "typelib.load.registry", "typelib.load"]
        .into_iter()
        .all(|op| authorize_native_com(op, name).is_ok())
}

fn key(request: &TypeLibResolveRequest) -> Key {
    (
        request.reference_name.clone(),
        request.importlib_hint.clone(),
        request.libid_hint.clone(),
        request.major_version_hint,
        request.minor_version_hint,
        request.lcid_hint,
    )
}

/// A thread that panicked left whole values behind: each change is one step.
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn registered(request: &TypeLibResolveRequest) -> Option<Registered> {
    let identity = calcvba_com::resolve_known_typelib_identity(request)?;
    let file = registered_file(&identity).and_then(|path| FileStamp::of(&path));
    Some(Registered { identity, file })
}

/// The file Windows loads the library from.
#[cfg(windows)]
fn registered_file(identity: &TypeLibResolvedIdentity) -> Option<PathBuf> {
    use windows_sys::Win32::Foundation::{SysFreeString, SysStringLen};
    use windows_sys::Win32::System::Ole::QueryPathOfRegTypeLib;

    let id = calcvba_com::windows_client::parse_guid_canonical(identity.libid.as_deref()?)?;
    let mut text = std::ptr::null();
    // SAFETY: `id` and `text` live through the call, which only reads the registry and needs no
    // initialized COM. On success it stores a BSTR that is ours to free.
    let result = unsafe {
        QueryPathOfRegTypeLib(
            &id,
            identity.major_version,
            identity.minor_version,
            identity.lcid.unwrap_or(0),
            &mut text,
        )
    };
    if result != 0 || text.is_null() {
        return None;
    }
    // SAFETY: `text` is the BSTR stored above: `SysStringLen` units, read before it is freed
    // and not used after.
    let path = unsafe {
        let units = std::slice::from_raw_parts(text, SysStringLen(text) as usize);
        let path = String::from_utf16_lossy(units);
        SysFreeString(text);
        path
    };
    let path = path.trim_end_matches('\0').trim().trim_matches('"');
    // `program.exe\4` is the fourth library in the program.
    Some(match path.rsplit_once('\\') {
        Some((file, number))
            if !number.is_empty() && number.bytes().all(|digit| digit.is_ascii_digit()) =>
        {
            file.into()
        }
        _ => path.into(),
    })
}

#[cfg(not(windows))]
fn registered_file(_: &TypeLibResolvedIdentity) -> Option<PathBuf> {
    None
}
