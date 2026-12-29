//! What the referenced libraries declare, for an object browser. Each library is read whole on
//! a thread of its own, since a large one takes seconds, and kept by its identity and version:
//! projects that reference the same one share it, and a changed reference is another library.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use calcvba_com::library_names::{LibraryNames, read_library_names};
use calcvba_com::{InstalledTypeLib, TypeLibMetadataBlob, TypeLibResolveRequest};
use calcvba_symbol::TypeLibResolver;
use calcvba_symbol::manifest::{ProjectReference, SymbolProjectManifest};
use calcvba_symbol::model::fold_identifier;

/// After this long a library that could not be read is tried again: it may be registered now.
const RETRY_AFTER: Duration = Duration::from_secs(30);

/// A library of a project, by the name code qualifies with.
#[derive(Debug, Clone)]
pub struct LibraryReference {
    pub name: String,
    source: Source,
}

#[derive(Debug, Clone)]
enum Source {
    /// VBA's own, which the compiler has a list of.
    Vba,
    TypeLibrary(TypeLibResolveRequest),
}

impl LibraryReference {
    /// The id the reference gives, `{420B2830-E718-11CF-893D-00A0C9054228}`.
    pub fn guid(&self) -> Option<String> {
        match &self.source {
            Source::Vba => None,
            Source::TypeLibrary(request) => request.libid_hint.as_deref().map(braced),
        }
    }

    /// Whether this is version `major.minor`, as far as the reference says one.
    pub fn is_version(&self, major: u16, minor: u16) -> bool {
        match &self.source {
            Source::Vba => false,
            Source::TypeLibrary(request) => {
                request.major_version_hint.is_none_or(|v| v == major)
                    && request.minor_version_hint.is_none_or(|v| v == minor)
            }
        }
    }

    fn key(&self) -> Key {
        match &self.source {
            Source::Vba => Key::default(),
            Source::TypeLibrary(request) => Key {
                // The name is what finds a library without an id, and only then.
                library: match &request.libid_hint {
                    Some(id) => braced(id),
                    None => request.reference_name.to_ascii_lowercase(),
                },
                version: (request.major_version_hint, request.minor_version_hint),
                lcid: request.lcid_hint,
                file: request.importlib_hint.clone(),
            },
        }
    }
}

/// `id` with braces, in upper case.
pub fn braced(id: &str) -> String {
    format!(
        "{{{}}}",
        id.trim().trim_matches(['{', '}']).to_ascii_uppercase()
    )
}

/// The libraries `manifest` references, VBA's own first, then in the order of the references.
pub fn library_references(manifest: &SymbolProjectManifest) -> Vec<LibraryReference> {
    let mut found = vec![LibraryReference {
        name: "VBA".into(),
        source: Source::Vba,
    }];
    let requests = manifest.references.iter().filter_map(|reference| {
        if let ProjectReference::HostInjected {
            referenced_project_name: name,
        } = reference
        {
            let library = name
                .split_once('.')
                .map_or(name.as_str(), |(library, _)| library);
            return Some(TypeLibResolveRequest {
                reference_name: library.to_string(),
                requested_coclass: None,
                importlib_hint: None,
                libid_hint: None,
                major_version_hint: None,
                minor_version_hint: None,
                lcid_hint: None,
            });
        }
        calcvba_symbol::provider::type_library_request(reference)
    });
    for request in requests {
        let reference = LibraryReference {
            name: request.reference_name.clone(),
            source: Source::TypeLibrary(request),
        };
        let known = found.iter().any(|other: &LibraryReference| {
            other.name.eq_ignore_ascii_case(&reference.name)
                && (matches!(other.source, Source::Vba) || other.key() == reference.key())
        });
        if !known {
            found.push(reference);
        }
    }
    found
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
struct Key {
    library: String,
    version: (Option<u16>, Option<u16>),
    lcid: Option<u32>,
    file: Option<String>,
}

/// A library that was read.
#[derive(Debug)]
pub struct Library {
    pub names: LibraryNames,
    /// Its file; none for a library CalcVBA describes itself.
    pub path: Option<String>,
    /// The kinds of program it is registered for: `win32`, `win64`.
    pub platforms: Vec<&'static str>,
}

#[derive(Debug, Clone)]
pub enum LibraryState {
    /// It is being read: ask again.
    Pending,
    Ready(Arc<Library>),
    /// It cannot be read, and why.
    Unavailable(String),
}

type Reader = dyn Fn(&TypeLibResolveRequest) -> Result<Library, String> + Send + Sync;

/// The names of [`Libraries::app_names`], and what they were taken from.
struct AppNames {
    from: AppObjects,
    names: Arc<Vec<String>>,
}

/// A library's application objects, each with what the compiler knows of its class. Two are
/// equal at no cost while the resolver keeps the library.
type AppObjects = Vec<(String, Option<Arc<TypeLibMetadataBlob>>)>;

/// The libraries read so far.
pub struct Libraries {
    reader: Arc<Reader>,
    states: Arc<Mutex<HashMap<Key, (LibraryState, Instant)>>>,
    app_names: Mutex<HashMap<Key, AppNames>>,
}

impl Default for Libraries {
    fn default() -> Self {
        let installed = Mutex::new(Vec::new());
        Self::with_reader(move |request| read(request, &installed))
    }
}

impl Libraries {
    /// Libraries `reader` reads: it is called on another thread than the caller's.
    pub fn with_reader(
        reader: impl Fn(&TypeLibResolveRequest) -> Result<Library, String> + Send + Sync + 'static,
    ) -> Self {
        Self {
            reader: Arc::new(reader),
            states: Arc::default(),
            app_names: Mutex::default(),
        }
    }

    /// The names code can use without the library's application object (Excel's `Range`), but
    /// for hidden ones. None while the library is read; asked for on each key, so kept until the
    /// compiler's library changes.
    pub(crate) fn app_names(
        &self,
        reference: &LibraryReference,
        typelibs: &dyn TypeLibResolver,
    ) -> Arc<Vec<String>> {
        let (Source::TypeLibrary(request), LibraryState::Ready(library)) =
            (&reference.source, self.get(reference))
        else {
            return Arc::default();
        };
        let key = reference.key();
        let from = app_objects(request, typelibs);
        if let Some(known) = locked(&self.app_names).get(&key)
            && known.from == from
        {
            return known.names.clone();
        }
        let names = Arc::new(app_names(&from, &library.names));
        let kept = AppNames {
            from,
            names: names.clone(),
        };
        locked(&self.app_names).insert(key, kept);
        names
    }

    /// The library `reference` names, which starts to be read when it is first asked for.
    pub fn get(&self, reference: &LibraryReference) -> LibraryState {
        let Source::TypeLibrary(request) = &reference.source else {
            return LibraryState::Ready(vba());
        };
        let key = reference.key();
        let mut states = locked(&self.states);
        if let Some((state, since)) = states.get(&key)
            && !(matches!(state, LibraryState::Unavailable(_)) && since.elapsed() > RETRY_AFTER)
        {
            return state.clone();
        }
        states.insert(key.clone(), (LibraryState::Pending, Instant::now()));
        drop(states);

        let (reader, request) = (self.reader.clone(), request.clone());
        let (all, read_key) = (self.states.clone(), key.clone());
        let started = std::thread::Builder::new()
            .name(format!("library {}", reference.name))
            .spawn(move || {
                // Whatever happens, the library does not stay pending.
                let read =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| reader(&request)))
                        .unwrap_or_else(|_| Err("reading the library failed".into()));
                let state = match read {
                    Ok(library) => LibraryState::Ready(Arc::new(library)),
                    Err(message) => LibraryState::Unavailable(message),
                };
                locked(&all).insert(read_key, (state, Instant::now()));
            });
        if let Err(error) = started {
            let state = LibraryState::Unavailable(error.to_string());
            locked(&self.states).insert(key, (state.clone(), Instant::now()));
            return state;
        }
        LibraryState::Pending
    }
}

fn app_objects(request: &TypeLibResolveRequest, typelibs: &dyn TypeLibResolver) -> AppObjects {
    let resolve = |request: &TypeLibResolveRequest| {
        let library = typelibs.resolve_shared(request)?;
        Some(library.metadata().clone())
    };
    let Some(library) = resolve(request) else {
        return Vec::new();
    };
    let class = |name: &String| {
        let request = TypeLibResolveRequest {
            requested_coclass: Some(name.clone()),
            ..request.clone()
        };
        (name.clone(), resolve(&request))
    };
    let objects = library.app_objects.iter();
    objects.map(|object| class(&object.coclass)).collect()
}

/// The names of [`Libraries::app_names`]: the members the compiler finds without a receiver,
/// where `library` says which of them are hidden.
fn app_names(objects: &AppObjects, library: &LibraryNames) -> Vec<String> {
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    for (class, metadata) in objects {
        // The Excel description shipped with the engine has no `Global`, only `Application`,
        // whose members those of `Global` are.
        let declared = [class.as_str(), "Application"]
            .into_iter()
            .find_map(|name| {
                library
                    .types
                    .iter()
                    .find(|ty| ty.name.eq_ignore_ascii_case(name))
            });
        let hidden: HashSet<String> = declared
            .into_iter()
            .flat_map(|ty| &ty.members)
            .filter(|member| member.hidden)
            .map(|member| fold_identifier(&member.name))
            .collect();
        for member in metadata.iter().flat_map(|metadata| &metadata.members) {
            let folded = fold_identifier(&member.name);
            if !member.name.starts_with('_') && !hidden.contains(&folded) && seen.insert(folded) {
                found.push(member.name.clone());
            }
        }
    }
    found
}

/// A thread that panicked left whole values behind: each insert is one step.
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn vba() -> Arc<Library> {
    static VBA: std::sync::OnceLock<Arc<Library>> = std::sync::OnceLock::new();
    VBA.get_or_init(|| {
        Arc::new(Library {
            names: crate::vba_library::vba_library().clone(),
            path: None,
            platforms: Vec::new(),
        })
    })
    .clone()
}

/// The library `request` names, with its file. `installed`: the registered libraries as last
/// listed, which takes a second or two.
fn read(
    request: &TypeLibResolveRequest,
    installed: &Mutex<Vec<InstalledTypeLib>>,
) -> Result<Library, String> {
    let names = read_library_names(request)?;
    let find = |list: &[InstalledTypeLib]| {
        list.iter()
            .find(|library| {
                braced(&library.guid) == braced(&names.guid)
                    && (library.major_version, library.minor_version)
                        == (names.major_version, names.minor_version)
            })
            .map(|library| (library.path.clone(), library.platforms.clone()))
    };
    let mut list = locked(installed);
    let mut file = find(&list);
    if file.is_none() {
        *list = calcvba_com::installed_typelibs();
        file = find(&list);
    }
    drop(list);
    let (path, platforms) = match file {
        Some((path, platforms)) => (Some(path), platforms),
        // Read from the file the reference gives, without a registration.
        None => (
            request
                .importlib_hint
                .clone()
                .filter(|path| std::path::Path::new(path).is_absolute()),
            Vec::new(),
        ),
    };
    Ok(Library {
        names,
        path,
        platforms,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    fn reference(name: &str, guid: &str, minor: u16) -> ProjectReference {
        ProjectReference::TypeLibrary {
            name: name.into(),
            guid: Some(guid.into()),
            version_major: Some(1),
            version_minor: Some(minor),
            lcid: Some(0),
            import_lib: None,
        }
    }

    fn references(references: Vec<ProjectReference>) -> Vec<LibraryReference> {
        library_references(&SymbolProjectManifest {
            project_name: "P".into(),
            project_kind: calcvba_symbol::manifest::ProjectKind::Source,
            modules: Vec::new(),
            references,
            reference_projects: Vec::new(),
            conditional_constants: Default::default(),
            conditional_compilation_target: Default::default(),
            codepage: None,
        })
    }

    fn settled(libraries: &Libraries, reference: &LibraryReference) -> LibraryState {
        for _ in 0..2_000 {
            match libraries.get(reference) {
                LibraryState::Pending => std::thread::sleep(Duration::from_millis(5)),
                state => return state,
            }
        }
        panic!("{} stays pending", reference.name);
    }

    fn named(name: &str) -> Library {
        Library {
            names: LibraryNames {
                name: name.into(),
                description: String::new(),
                guid: String::new(),
                major_version: 1,
                minor_version: 0,
                types: Vec::new(),
            },
            path: None,
            platforms: Vec::new(),
        }
    }

    #[test]
    fn a_library_is_pending_until_it_is_read_and_read_once() {
        let (go, wait) = channel::<()>();
        let (wait, reads) = (Mutex::new(wait), Arc::new(Mutex::new(0)));
        let count = reads.clone();
        let libraries = Libraries::with_reader(move |request| {
            wait.lock().unwrap().recv().unwrap();
            *count.lock().unwrap() += 1;
            Ok(named(&request.reference_name))
        });
        let mine = &references(vec![reference("Lib", "{A}", 0)])[1];
        assert!(matches!(libraries.get(mine), LibraryState::Pending));
        assert!(matches!(libraries.get(mine), LibraryState::Pending));
        go.send(()).unwrap();
        assert!(matches!(settled(&libraries, mine), LibraryState::Ready(_)));
        // Another project that references it, however it writes the id.
        let other = &references(vec![reference("Lib", "a", 0)])[1];
        assert!(matches!(libraries.get(other), LibraryState::Ready(_)));
        assert_eq!(*reads.lock().unwrap(), 1);
    }

    #[test]
    fn a_library_that_cannot_be_read_does_not_stay_pending() {
        let libraries = Libraries::with_reader(|request| match &*request.reference_name {
            "Gone" => Err("not registered".into()),
            _ => panic!("a broken library"),
        });
        let found = references(vec![
            reference("Gone", "{A}", 0),
            reference("Bad", "{B}", 0),
        ]);
        assert!(
            matches!(settled(&libraries, &found[1]), LibraryState::Unavailable(m) if m == "not registered")
        );
        assert!(matches!(
            settled(&libraries, &found[2]),
            LibraryState::Unavailable(_)
        ));
    }

    #[test]
    fn another_version_is_another_library() {
        let libraries = Libraries::with_reader(|request| {
            Ok(named(&format!("{:?}", request.minor_version_hint)))
        });
        for minor in [0, 1] {
            let found = references(vec![reference("Lib", "{A}", minor)]);
            let LibraryState::Ready(library) = settled(&libraries, &found[1]) else {
                panic!("not read");
            };
            assert_eq!(library.names.name, format!("Some({minor})"));
        }
    }

    #[test]
    fn vba_is_the_compilers_own_list_whatever_is_referenced() {
        let found = references(vec![reference(
            "VBA",
            "{000204EF-0000-0000-C000-000000000046}",
            2,
        )]);
        assert_eq!(found.len(), 1);
        let libraries = Libraries::with_reader(|_| panic!("VBA is not read from a file"));
        let LibraryState::Ready(vba) = libraries.get(&found[0]) else {
            panic!("VBA is always there");
        };
        assert!(vba.path.is_none());
        assert!(vba.names.types.iter().any(|ty| ty.name == "Strings"));
    }
}
