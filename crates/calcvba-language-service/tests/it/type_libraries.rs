//! Type libraries kept between edits: the same answers, and a changed library is read again.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use calcvba_com::{
    ComPolicyScope, TypeLibMetadataBlob, TypeLibResolveRequest, resolve_known_typelib_identity,
};
use calcvba_language_service::type_libraries::{CachedTypeLibraries, FileStamp, Registered};
use calcvba_language_service::{ModuleKind, SharedTypeLibResolver, Workspace};
use calcvba_symbol::manifest::{ProjectReference, SymbolProjectManifest};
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
        class_prog_ids: Vec::new(),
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
    let cache = CachedTypeLibraries::installed(HOUR);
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

/// The registered library itself: after one that may read it, and before.
#[test]
fn a_refused_caller_and_a_permitted_one_do_not_get_each_others_answer() {
    let request = library(SCRIPTING, "Scripting", Some("Dictionary"));
    let refused = |typelibs: &dyn TypeLibResolver| {
        let _denied = ComPolicyScope::enter(|_, _| Err("no COM".into()));
        typelibs.resolve(&request)
    };
    let (allowed, denied) = (
        CatalogTypeLibResolver.resolve(&request),
        refused(&CatalogTypeLibResolver),
    );
    for refused_first in [true, false] {
        let cache = CachedTypeLibraries::installed(HOUR);
        for turn in 0..4 {
            if (turn % 2 == 0) == refused_first {
                assert_eq!(refused(&cache), denied, "{turn}");
            } else {
                assert_eq!(cache.resolve(&request), allowed, "{turn}");
            }
        }
    }
}

/// Only reading the file is refused, not finding out which file: what the engine describes is
/// not kept as the library.
#[test]
fn a_refusal_of_one_step_is_not_kept() {
    let request = library(SCRIPTING, "Scripting", Some("Dictionary"));
    let cache = CachedTypeLibraries::installed(HOUR);
    for step in [
        "typelib.load",
        "typelib.load.registry",
        "typelib.resolve",
        "typelib.interface",
    ] {
        let _denied = ComPolicyScope::enter(move |op, _| {
            if op == step {
                Err("refused".into())
            } else {
                Ok(())
            }
        });
        assert_eq!(
            cache.resolve(&request),
            CatalogTypeLibResolver.resolve(&request),
            "{step}"
        );
    }
    assert_eq!(
        cache.resolve(&request),
        CatalogTypeLibResolver.resolve(&request)
    );
}

#[test]
fn one_library_under_two_names_answers_to_each() {
    let cache = CachedTypeLibraries::installed(HOUR);
    for _ in 0..2 {
        for name in ["Scripting", "Files"] {
            for ty in [None, Some("Dictionary")] {
                let request = library(SCRIPTING, name, ty);
                assert_eq!(
                    cache.resolve(&request),
                    CatalogTypeLibResolver.resolve(&request)
                );
            }
        }
    }
    let cache: SharedTypeLibResolver = Arc::new(cache);
    let bind = |name: &str, typelibs: &dyn TypeLibResolver| {
        let text = format!(
            "Option Explicit\r\nSub Main()\r\n    Dim f As {name}.FileSystemObject\r\n    Set f = New {name}.FileSystemObject\r\n    Debug.Print f.FileExists(\"a\"), {name}.ForReading\r\nEnd Sub\r\n"
        );
        bound(&with_reference(name, SCRIPTING, &text), typelibs)
    };
    for name in ["Scripting", "Files", "Scripting"] {
        assert_eq!(bind(name, &*cache), bind(name, &CatalogTypeLibResolver));
    }
}

/// Both have the same `cache_key`.
#[test]
fn stdole_gives_a_font_and_then_a_picture() {
    let cache = CachedTypeLibraries::installed(HOUR);
    let ask = |ty: &str| {
        let request = library("{00020430-0000-0000-C000-000000000046}", "stdole", Some(ty));
        let kept = cache.resolve_shared(&request).unwrap();
        let direct = CatalogTypeLibResolver.resolve_shared(&request).unwrap();
        assert_eq!(kept.metadata(), direct.metadata());
        assert_eq!(kept.interface_iid(), direct.interface_iid());
        kept
    };
    let (font, picture) = (ask("StdFont"), ask("StdPicture"));
    assert_ne!(font.metadata().members, picture.metadata().members);
    assert!(Arc::ptr_eq(font.metadata(), ask("StdFont").metadata()));
}

/// The types of a library have one list of constants, and an analysis is given what was kept.
#[test]
fn what_is_kept_is_shared() {
    // The engine describes Excel where no library is registered.
    let (guid, name, class) = if cfg!(windows) {
        (SCRIPTING, "Scripting", "Dictionary")
    } else {
        (EXCEL, "Excel", "Range")
    };
    let cache = CachedTypeLibraries::installed(HOUR);
    let ask = |ty| cache.resolve_shared(&library(guid, name, ty)).unwrap();
    let (whole, one, again) = (ask(None), ask(Some(class)), ask(Some(class)));
    assert!(Arc::ptr_eq(one.metadata(), again.metadata()));
    if cfg!(windows) {
        assert!(!whole.metadata().constants.is_empty());
        assert!(Arc::ptr_eq(
            &whole.metadata().constants,
            &one.metadata().constants
        ));
    }
}

/// A reference without an id goes past the cache.
#[test]
fn a_host_reference_to_one_class_is_answered_as_without_the_cache() {
    for text in [
        "Sub Main()\r\n    Application.Visible = True\r\nEnd Sub\r\n",
        "Option Explicit\r\nSub Main()\r\n    Dim n As Long\r\n    n = xlUp\r\nEnd Sub\r\n",
    ] {
        let mut manifest = project(
            "Book",
            vec![module("Main", ModuleKind::Procedural, text)],
            &[],
        );
        manifest.references.push(ProjectReference::HostInjected {
            referenced_project_name: "Excel.Application".into(),
        });
        let direct = bound(&manifest, &CatalogTypeLibResolver);
        let cache = CachedTypeLibraries::installed(HOUR);
        for _ in 0..2 {
            assert_eq!(bound(&manifest, &cache), direct);
        }
    }
}

/// With an empty cache and with a filled one, on Excel's own library where it is installed.
#[test]
fn a_program_compiles_the_same_with_an_empty_and_a_filled_cache() {
    let good = "Option Explicit\r\nSub Main()\r\n    Dim r As Range, w As Excel.Worksheet\r\n    Set w = ActiveWorkbook.Worksheets(1)\r\n    Set r = w.Range(\"A1\").End(xlDown)\r\n    r.Value = Application.WorksheetFunction.Sum(r) + xlUp\r\n    r.Font.Bold = True\r\nEnd Sub\r\n";
    let bad = "Option Explicit\r\nSub Main()\r\n    Dim r As Range\r\n    r.Rwo = 1\r\n    n = xlNothing\r\nEnd Sub\r\n";
    for text in [good, bad] {
        let manifest = with_reference("Excel", EXCEL, text);
        let cache: SharedTypeLibResolver = Arc::new(CachedTypeLibraries::installed(HOUR));
        let direct = bound(&manifest, &CatalogTypeLibResolver);
        assert_eq!(bound(&manifest, &*cache), direct, "empty");
        assert_eq!(bound(&manifest, &*cache), direct, "filled");
        let diagnostics = |typelibs: SharedTypeLibResolver| {
            let mut ws = Workspace::with_type_libraries(typelibs);
            let book = ws.add_project(manifest.clone()).unwrap();
            format!("{:?}", ws.diagnostics(book))
        };
        let direct = diagnostics(Arc::new(CatalogTypeLibResolver));
        let empty = Arc::new(CachedTypeLibraries::installed(HOUR));
        assert_eq!(diagnostics(empty.clone()), direct, "empty");
        assert_eq!(diagnostics(empty), direct, "filled");
    }
}

/// A class registered under another ProgID, in the same file.
#[test]
fn a_changed_registration_is_read_again() {
    let read = Recorded::new(EmbeddedTypeLibResolver);
    let name = Arc::new(Mutex::new("Excel.Application"));
    let now = name.clone();
    let cache = CachedTypeLibraries::new(
        read.clone(),
        move |request| {
            Some(Registered {
                class_prog_ids: vec![("Application".into(), now.lock().unwrap().to_string())],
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
    *name.lock().unwrap() = "Excel.Application.16";
    assert_eq!((reads(), reads()), (2, 2));
}

/// Names a project gives a library while it is typed do not add up, nor do large libraries.
#[test]
fn only_so_much_is_kept() {
    let read = Recorded::new(EmbeddedTypeLibResolver);
    let cache =
        CachedTypeLibraries::new(read.clone(), unchanged, HOUR).limited_to(6, Duration::ZERO);
    let ask = |name: &str, ty: &str| {
        assert!(cache.resolve(&library(EXCEL, name, Some(ty))).is_some());
        read.count()
    };
    // Each is a library and a type.
    for (n, name) in ["A", "B", "C", "D"].into_iter().enumerate() {
        assert_eq!(ask(name, "Range"), n + 1);
    }
    assert_eq!(ask("D", "Range"), 4, "the last is kept");
    assert_eq!(ask("A", "Range"), 5, "the first is not");
    // One library that is larger than the limit leaves no room for others, and stays.
    let types = [
        "Range",
        "Workbook",
        "Worksheet",
        "Application",
        "Font",
        "Name",
        "Window",
    ];
    for ty in types {
        ask("E", ty);
    }
    let before = read.count();
    for ty in types {
        assert_eq!(ask("E", ty), before, "{ty}");
    }
    assert_eq!(ask("A", "Range"), before + 1);
}

/// They are in use together, so neither pushes the other out.
#[test]
fn the_libraries_of_one_project_are_kept_over_the_limit() {
    let text = "Sub Main()\r\n    Dim a As Excel.Range, b As Other.Worksheet\r\nEnd Sub\r\n";
    let mut manifest = with_reference("Excel", EXCEL, text);
    let other = with_reference("Other", EXCEL, text);
    manifest.references.extend(other.references);
    let read = Recorded::new(EmbeddedTypeLibResolver);
    let cache = CachedTypeLibraries::new(read.clone(), unchanged, HOUR).limited_to(6, HOUR);
    let first = bound(&manifest, &cache);
    assert!(first.is_ok(), "{first:?}");
    let reads = read.count();
    for name in ["Excel", "Other"] {
        let asked = read.asked.lock().unwrap();
        let types = asked
            .iter()
            .filter(|request| request.reference_name == name);
        assert!(types.count() > 6, "{name}");
    }
    assert_eq!(bound(&manifest, &cache), first);
    assert_eq!(read.count(), reads, "read again");
}

fn with_reference(name: &str, guid: &str, text: &str) -> SymbolProjectManifest {
    let mut manifest = project(
        "Book",
        vec![module("Main", ModuleKind::Procedural, text)],
        &[],
    );
    manifest.references.push(ProjectReference::TypeLibrary {
        name: name.into(),
        guid: Some(guid.into()),
        version_major: None,
        version_minor: None,
        lcid: None,
        import_lib: None,
    });
    manifest
}

/// The program with its bindings, or the error.
fn bound(
    manifest: &SymbolProjectManifest,
    typelibs: &dyn TypeLibResolver,
) -> Result<String, String> {
    calcvba_bind::bind_program(manifest, typelibs)
        .map(|program| format!("{program:?}"))
        .map_err(|error| format!("{error:?}"))
}
