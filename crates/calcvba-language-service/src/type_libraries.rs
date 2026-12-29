//! The type libraries projects compile against, kept between edits. An analysis asks for each
//! type it can reach, 275 times for Excel, and a registered library is read again for each: that
//! takes seconds after every edit.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use calcvba_com::{
    ComInterfaceIid, TypeLibMetadataBlob, TypeLibRead, TypeLibResolveRequest,
    TypeLibResolvedIdentity, TypeLibWhole, typelib_read_authorized,
};
use calcvba_symbol::{CatalogTypeLibResolver, DictionarySource, SharedTypeLib, TypeLibResolver};

use crate::SharedTypeLibResolver;

/// How long a library counts as unchanged before its registration and file are looked at again.
const RECHECK_AFTER: Duration = Duration::from_secs(1);

/// How much is kept: types, with each library counted as one more. Excel has 275 that a project
/// can reach. The library looked at longest ago goes first. More is kept for as long as the
/// libraries that make it up are in use ([`IN_USE_FOR`]).
const MOST_KEPT: usize = 2_000;

/// A library looked at within this time is in use and stays, also over the limit: else the
/// libraries of one large project push each other out, and each analysis reads them all again.
const IN_USE_FOR: Duration = Duration::from_secs(60);

/// The registered libraries and those the engine describes, one cache for the process.
pub(crate) fn installed() -> SharedTypeLibResolver {
    static INSTALLED: OnceLock<Arc<CachedTypeLibraries>> = OnceLock::new();
    // A browser has no registered libraries, and `Instant::now` panics there.
    if cfg!(target_family = "wasm") {
        return Arc::new(CatalogTypeLibResolver);
    }
    INSTALLED
        .get_or_init(|| Arc::new(CachedTypeLibraries::installed(RECHECK_AFTER)))
        .clone()
}

/// What a reference stands for now. A library is read again when this differs from before.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Registered {
    pub identity: TypeLibResolvedIdentity,
    /// None for a library the engine describes.
    pub file: Option<FileStamp>,
    /// What its classes are registered under, which can change while the file does not.
    pub class_prog_ids: Vec<(String, String)>,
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
type Read = dyn Fn(&TypeLibResolveRequest, &Registered, Option<&TypeLibWhole>) -> Option<TypeLibRead>
    + Send
    + Sync;

/// What `inner` reads, kept until the library changes. Its answers are the same.
pub struct CachedTypeLibraries {
    inner: SharedTypeLibResolver,
    look: Box<Look>,
    read: Box<Read>,
    recheck_after: Duration,
    limit: usize,
    in_use_for: Duration,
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
    first: Option<First>,
    /// By type; none for the library itself.
    types: HashMap<Option<String>, SharedTypeLib>,
}

/// The first type read of a library, and what that read found in the whole of it: the types
/// read after it share both.
#[derive(Clone)]
struct First {
    whole: Arc<TypeLibWhole>,
    ty: SharedTypeLib,
}

impl CachedTypeLibraries {
    /// `look` says what a library's request stands for now; it is asked again after
    /// `recheck_after`.
    pub fn new(
        inner: SharedTypeLibResolver,
        look: impl Fn(&TypeLibResolveRequest) -> Option<Registered> + Send + Sync + 'static,
        recheck_after: Duration,
    ) -> Self {
        let reader = inner.clone();
        Self {
            inner,
            look: Box::new(look),
            read: Box::new(move |request, _, _| {
                let blob = reader.resolve(request)?;
                // A library that could not be read has nothing in it.
                let complete = !(blob.coclass_names.is_empty()
                    && blob.constants.is_empty()
                    && blob.members.is_empty()
                    && blob.events.is_empty());
                Some(TypeLibRead {
                    blob,
                    whole: None,
                    complete,
                })
            }),
            recheck_after,
            limit: MOST_KEPT,
            in_use_for: IN_USE_FOR,
            libraries: Mutex::default(),
        }
    }

    /// Keeps no more than `limit` types and libraries together, except for libraries looked at
    /// within `in_use_for`.
    pub fn limited_to(self, limit: usize, in_use_for: Duration) -> Self {
        Self {
            limit,
            in_use_for,
            ..self
        }
    }

    /// What [`CatalogTypeLibResolver`] reads.
    pub fn installed(recheck_after: Duration) -> Self {
        Self {
            read: Box::new(read_installed),
            ..Self::new(Arc::new(CatalogTypeLibResolver), registered, recheck_after)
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
        let library = TypeLibResolveRequest {
            requested_coclass: None,
            ..request.clone()
        };
        let now = (self.look)(&library);
        // One that may not read sees another library, or none: that says nothing about this one.
        if let Some(now) = &now
            && !typelib_read_authorized(request, &now.identity)
        {
            return None;
        }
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
            key.clone(),
            Library {
                registered: registered.clone(),
                checked,
                first: None,
                types: HashMap::new(),
            },
        );
        self.drop_oldest(&mut libraries, &key);
        Some(registered)
    }

    fn drop_oldest(&self, libraries: &mut HashMap<Key, Library>, in_use: &Key) {
        let mut kept: usize = libraries
            .values()
            .map(|library| 1 + library.types.len())
            .sum();
        while kept > self.limit {
            let oldest = libraries
                .iter()
                .filter(|(key, library)| {
                    *key != in_use && library.checked.elapsed() >= self.in_use_for
                })
                .min_by_key(|(_, library)| library.checked)
                .map(|(key, _)| key.clone());
            let Some(library) = oldest.and_then(|key| libraries.remove(&key)) else {
                break;
            };
            kept -= 1 + library.types.len();
        }
    }

    /// The library `request` is for, where this thread may read it. One that may not gets what
    /// the engine describes, which is neither kept nor answered from what others read.
    fn usable(&self, request: &TypeLibResolveRequest) -> Option<Arc<Registered>> {
        // Without an id each type is looked up by its own ProgID, in whichever library has it.
        request.libid_hint.as_ref()?;
        // Before anything is looked up: what a refused lookup finds must not replace the library.
        let named = TypeLibResolvedIdentity {
            reference_name: request.reference_name.clone(),
            requested_coclass: None,
            importlib: request
                .importlib_hint
                .clone()
                .unwrap_or_else(|| request.reference_name.clone()),
            libid: request.libid_hint.clone(),
            major_version: 0,
            minor_version: 0,
            lcid: None,
            cache_key: String::new(),
        };
        if !typelib_read_authorized(request, &named) {
            return None;
        }
        let current = self.current(request)?;
        typelib_read_authorized(request, &current.identity).then_some(current)
    }

    fn kept(
        &self,
        request: &TypeLibResolveRequest,
        current: &Arc<Registered>,
    ) -> (Option<SharedTypeLib>, Option<First>) {
        let libraries = locked(&self.libraries);
        match libraries.get(&key(request)) {
            Some(library) if Arc::ptr_eq(&library.registered, current) => (
                library.types.get(&request.requested_coclass).cloned(),
                library.first.clone(),
            ),
            _ => (None, None),
        }
    }

    fn keep(
        &self,
        request: &TypeLibResolveRequest,
        current: &Arc<Registered>,
        ty: &SharedTypeLib,
        whole: Option<TypeLibWhole>,
    ) {
        let key = key(request);
        let mut libraries = locked(&self.libraries);
        // Else it was read from a library that has changed since.
        if let Some(library) = libraries.get_mut(&key)
            && Arc::ptr_eq(&library.registered, current)
        {
            if library.first.is_none()
                && let Some(whole) = whole
            {
                library.first = Some(First {
                    whole: Arc::new(whole),
                    ty: ty.clone(),
                });
            }
            library
                .types
                .insert(request.requested_coclass.clone(), ty.clone());
            self.drop_oldest(&mut libraries, &key);
        }
    }
}

impl TypeLibResolver for CachedTypeLibraries {
    fn resolve(&self, request: &TypeLibResolveRequest) -> Option<TypeLibMetadataBlob> {
        if self.usable(request).is_none() {
            return self.inner.resolve(request);
        }
        Some((**self.resolve_shared(request)?.metadata()).clone())
    }

    fn resolve_shared(&self, request: &TypeLibResolveRequest) -> Option<SharedTypeLib> {
        let Some(current) = self.usable(request) else {
            return self.inner.resolve_shared(request);
        };
        let (kept, first) = self.kept(request, &current);
        if kept.is_some() {
            return kept;
        }
        let known = first.as_ref().map(|first| &*first.whole);
        let read = (self.read)(request, &current, known)?;
        let iid = self.inner.interface_iid(request, &read.blob);
        // An interface's id is read apart from it, and that failed. A class has none to read.
        let class = request.requested_coclass.as_ref().is_some_and(|ty| {
            let classes = &read.blob.coclass_names;
            classes.iter().any(|name| name.eq_ignore_ascii_case(ty))
        });
        let complete = read.complete && (class || iid.is_some() || !reads_iid(&read.blob));
        let ty = match &first {
            Some(first) => SharedTypeLib::with_sibling(read.blob, iid, &first.ty),
            None => SharedTypeLib::new(read.blob, iid),
        };
        if complete && typelib_read_authorized(request, &current.identity) {
            self.keep(request, &current, &ty, read.whole);
        }
        Some(ty)
    }

    fn dictionary_source(&self) -> DictionarySource {
        self.inner.dictionary_source()
    }

    fn interface_iid(
        &self,
        request: &TypeLibResolveRequest,
        blob: &TypeLibMetadataBlob,
    ) -> Option<ComInterfaceIid> {
        if reads_iid(blob)
            && let Some(current) = self.usable(request)
            && let (Some(kept), _) = self.kept(request, &current)
            && **kept.metadata() == *blob
        {
            return kept.interface_iid();
        }
        self.inner.interface_iid(request, blob)
    }
}

/// Whether the type's id is read from the library: only that of a type with events alone is.
fn reads_iid(blob: &TypeLibMetadataBlob) -> bool {
    blob.members.is_empty() && !blob.events.is_empty()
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
    let class_prog_ids = calcvba_com::registered_class_prog_ids(&identity);
    Some(Registered {
        identity,
        file,
        class_prog_ids,
    })
}

/// As [`CatalogTypeLibResolver`] reads it, except for what `known` has.
fn read_installed(
    request: &TypeLibResolveRequest,
    current: &Registered,
    known: Option<&TypeLibWhole>,
) -> Option<TypeLibRead> {
    let library = |identity: &TypeLibResolvedIdentity| {
        (
            identity.importlib.clone(),
            identity.libid.clone(),
            identity.major_version,
            identity.minor_version,
            identity.lcid,
        )
    };
    let identity = calcvba_com::resolve_known_typelib_identity(request)?;
    // It can have been registered anew since it was looked at.
    let same = library(&identity) == library(&current.identity);
    let mut read = calcvba_com::read_typelib_metadata(&identity, known.filter(|_| same));
    read.complete &= same;
    Some(read)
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
