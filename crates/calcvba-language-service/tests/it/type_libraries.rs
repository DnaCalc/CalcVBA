//! Type libraries kept between edits: the same answers, and a changed library is read again.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use calcvba_com::{
    ComPolicyScope, TypeLibMetadataBlob, TypeLibResolveRequest, resolve_known_typelib_identity,
};
use calcvba_language_service::type_libraries::{CachedTypeLibraries, FileStamp, Registered};
use calcvba_language_service::{ModuleKind, SharedTypeLibResolver, Workspace};
use calcvba_symbol::manifest::ProjectReference;
use calcvba_symbol::provider::EmbeddedTypeLibResolver;
use calcvba_symbol::{CatalogTypeLibResolver, TypeLibResolver};

use crate::common::{module, project};

const EXCEL: &str = "{00020813-0000-0000-C000-000000000046}";
const SCRIPTING: &str = "{420B2830-E718-11CF-893D-00A0C9054228}";
const HOUR: Duration = Duration::from_secs(3_600);

/// Answers as `inner` does, and keeps what it was asked.
struct Recorded {
    inner: SharedTypeLibResolver,
    asked: Mutex<Vec<TypeLibResolveRequest>>,
}

impl Recorded {
    fn new(inner: impl TypeLibResolver + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self {
            inner: Arc::new(inner),
            asked: Mutex::default(),
        })
    }

    fn count(&self) -> usize {
        self.asked.lock().unwrap().len()
    }
}

impl TypeLibResolver for Recorded {
    fn resolve(&self, request: &TypeLibResolveRequest) -> Option<TypeLibMetadataBlob> {
        self.asked.lock().unwrap().push(request.clone());
        self.inner.resolve(request)
    }
}

fn library(guid: &str, name: &str, ty: Option<&str>) -> TypeLibResolveRequest {
    TypeLibResolveRequest {
        reference_name: name.into(),
        requested_coclass: ty.map(str::to_string),
        importlib_hint: None,
        libid_hint: Some(guid.into()),
        major_version_hint: None,
        minor_version_hint: None,
        lcid_hint: None,
    }
}

fn unchanged(request: &TypeLibResolveRequest) -> Option<Registered> {
    let identity = resolve_known_typelib_identity(request)?;
    Some(Registered {
        identity,
        file: None,
    })
}

#[test]
fn an_edit_reads_no_library_again_and_the_answers_are_the_same() {
    let read = Recorded::new(EmbeddedTypeLibResolver);
    let cache = Arc::new(CachedTypeLibraries::new(read.clone(), unchanged, HOUR));
    let direct = Recorded::new(EmbeddedTypeLibResolver);
    let text = "Sub Main()\r\n    Range(\"A1\").\r\n    Dim r As Range, x As Long\r\n    x = r.Rwo\r\nEnd Sub\r\n";
    let caret = text.find("\").").unwrap() as u32 + 3;
    let answers = |typelibs: SharedTypeLibResolver, after_edit: &dyn Fn()| {
        let mut manifest = project(
            "Book",
            vec![module("Main", ModuleKind::Procedural, text)],
            &[],
        );
        manifest.references.push(ProjectReference::TypeLibrary {
            name: "Excel".into(),
            guid: Some(EXCEL.into()),
            version_major: None,
            version_minor: None,
            lcid: None,
            import_lib: None,
        });
        let mut ws = Workspace::with_type_libraries(typelibs);
        let book = ws.add_project(manifest).unwrap();
        let main = ws.modules(book)[0];
        let ask = |ws: &Workspace| {
            (
                ws.completions(main, caret),
                ws.hover(main, text.find("Range").unwrap() as u32),
                format!("{:?}", ws.diagnostics(book)),
            )
        };
        let first = ask(&ws);
        after_edit();
        ws.set_module_text(main, &format!("{text}' more\r\n"), 2)
            .unwrap();
        (first, ask(&ws))
    };
    let once = Mutex::new(0);
    let cached = answers(cache.clone(), &|| *once.lock().unwrap() = read.count());
    assert!(!cached.0.0.is_empty());
    assert_eq!(cached, answers(direct.clone(), &|| ()));
    assert_eq!(read.count(), *once.lock().unwrap(), "read again");
    assert!(read.count() < direct.count());
    for request in read.asked.lock().unwrap().iter() {
        let whole = EmbeddedTypeLibResolver.resolve(request);
        assert_eq!(cache.resolve(request), whole, "{request:?}");
    }
}

/// The library as Windows has it, where there is one.
#[test]
fn a_registered_library_is_the_same_from_the_cache() {
    let cache = CachedTypeLibraries::new(Arc::new(CatalogTypeLibResolver), unchanged, HOUR);
    for ty in [
        None,
        Some("Dictionary"),
        Some("IFileSystem"),
        Some("Nothing"),
    ] {
        let request = library(SCRIPTING, "Scripting", ty);
        let direct = CatalogTypeLibResolver.resolve(&request);
        for _ in 0..2 {
            let cached = cache.resolve(&request);
            assert_eq!(cached, direct, "{ty:?}");
            if let Some(blob) = &direct {
                assert_eq!(
                    cache.interface_iid(&request, blob),
                    CatalogTypeLibResolver.interface_iid(&request, blob)
                );
            }
        }
    }
}

#[test]
fn a_changed_file_is_read_again() {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let file = std::env::temp_dir().join(format!(
        "calcvba-typelib-{}-{}.tlb",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::write(&file, "one").unwrap();
    let read = Recorded::new(EmbeddedTypeLibResolver);
    let looked = file.clone();
    let cache = CachedTypeLibraries::new(
        read.clone(),
        move |request| {
            Some(Registered {
                file: FileStamp::of(&looked),
                ..unchanged(request)?
            })
        },
        Duration::ZERO,
    );
    let request = library(EXCEL, "Excel", Some("Range"));
    let reads = || {
        assert!(cache.resolve(&request).is_some());
        read.count()
    };
    assert_eq!((reads(), reads()), (1, 1));
    // Another size.
    std::fs::write(&file, "longer").unwrap();
    assert_eq!((reads(), reads()), (2, 2));
    // The same size, another date.
    let later = SystemTime::now() + HOUR;
    let handle = std::fs::File::options().write(true).open(&file).unwrap();
    handle.set_modified(later).unwrap();
    drop(handle);
    assert_eq!((reads(), reads()), (3, 3));
    std::fs::remove_file(&file).unwrap();
}

/// Finds nothing, or an empty library, until it is `ready`.
struct Late(AtomicU64);

impl TypeLibResolver for Late {
    fn resolve(&self, request: &TypeLibResolveRequest) -> Option<TypeLibMetadataBlob> {
        let mut blob = EmbeddedTypeLibResolver.resolve(request)?;
        match self.0.fetch_add(1, Ordering::Relaxed) {
            0 => None,
            1 => {
                blob.constants = Default::default();
                blob.coclass_names.clear();
                blob.members.clear();
                blob.events.clear();
                Some(blob)
            }
            _ => Some(blob),
        }
    }
}

#[test]
fn a_failed_read_is_not_kept() {
    let late = Arc::new(Late(AtomicU64::new(0)));
    let cache = CachedTypeLibraries::new(late.clone(), unchanged, HOUR);
    let request = library(EXCEL, "Excel", Some("Range"));
    assert_eq!(cache.resolve(&request), None);
    assert!(cache.resolve(&request).unwrap().members.is_empty());
    for _ in 0..3 {
        assert_eq!(
            cache.resolve(&request),
            EmbeddedTypeLibResolver.resolve(&request)
        );
    }
    assert_eq!(late.0.load(Ordering::Relaxed), 3);
}

/// A run that may not use COM is not given what others read, nor does it leave them its answer.
#[test]
fn a_thread_without_permission_goes_past_the_cache() {
    let read = Recorded::new(EmbeddedTypeLibResolver);
    let cache = CachedTypeLibraries::new(read.clone(), unchanged, HOUR);
    let request = library(EXCEL, "Excel", Some("Range"));
    {
        let _denied = ComPolicyScope::enter(|_, _| Err("no COM".into()));
        cache.resolve(&request);
        cache.resolve(&request);
        assert_eq!(read.count(), 2);
    }
    cache.resolve(&request);
    cache.resolve(&request);
    assert_eq!(read.count(), 3);
}

#[test]
fn two_clients_ask_at_once() {
    let cache =
        CachedTypeLibraries::new(Arc::new(EmbeddedTypeLibResolver), unchanged, Duration::ZERO);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                for ty in ["Range", "Workbook", "Worksheet", "Application"] {
                    let request = library(EXCEL, "Excel", Some(ty));
                    for _ in 0..5 {
                        assert_eq!(
                            cache.resolve(&request),
                            EmbeddedTypeLibResolver.resolve(&request)
                        );
                    }
                }
            });
        }
    });
}
