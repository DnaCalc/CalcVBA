//! The names a Mac's disk gives. A file's name may have its accents apart there (`e` and U+0301 for `é`): Finder
//! and other programs store it so, and the disk takes both spellings for one file. A macro's text has the accented
//! letter whole, as the names on Windows do, so the names are made whole before a macro sees or compares them.

use std::{
    borrow::Cow,
    ffi::OsString,
    path::{Path, PathBuf},
};

/// `text` with its accents whole (Unicode's form C) on a Mac, and as it is elsewhere.
pub(super) fn whole_text(text: &str) -> Cow<'_, str> {
    #[cfg(target_os = "macos")]
    if !text.is_ascii()
        && let Some(whole) = mac::composed(text)
        && whole != text
    {
        return Cow::Owned(whole);
    }
    Cow::Borrowed(text)
}

/// `path` with its accents whole, where that names the same file. A disk that tells the two spellings apart
/// keeps its own.
pub(super) fn whole_path(path: PathBuf) -> PathBuf {
    let whole = match path.to_str().map(whole_text) {
        Some(Cow::Owned(whole)) => PathBuf::from(whole),
        _ => return path,
    };
    if same_entry(&path, &whole) {
        whole
    } else {
        path
    }
}

/// The name of an entry of `folder` with its accents whole, by the rule of [`whole_path`].
pub(super) fn whole_name(folder: &Path, name: OsString) -> OsString {
    let whole = match name.to_str().map(whole_text) {
        Some(Cow::Owned(whole)) => OsString::from(whole),
        _ => return name,
    };
    if same_entry(&folder.join(&name), &folder.join(&whole)) {
        whole
    } else {
        name
    }
}

#[cfg(unix)]
fn same_entry(left: &Path, right: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let entry = |path| {
        std::fs::symlink_metadata(path)
            .map(|entry| (entry.dev(), entry.ino()))
            .ok()
    };
    entry(left).is_some_and(|left| entry(right) == Some(left))
}

#[cfg(not(unix))]
fn same_entry(_left: &Path, _right: &Path) -> bool {
    false
}

#[cfg(target_os = "macos")]
mod mac {
    use std::ffi::c_void;

    const FORM_C: isize = 2;

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFStringCreateMutable(allocator: *const c_void, longest: isize) -> *mut c_void;
        fn CFStringAppendCharacters(text: *mut c_void, units: *const u16, count: isize);
        fn CFStringNormalize(text: *mut c_void, form: isize);
        fn CFStringGetLength(text: *const c_void) -> isize;
        fn CFStringGetCharacters(text: *const c_void, range: Range, units: *mut u16);
        fn CFRelease(object: *const c_void);
    }

    #[repr(C)]
    struct Range {
        start: isize,
        count: isize,
    }

    /// `text` in Unicode's form C, by macOS's own tables.
    pub(super) fn composed(text: &str) -> Option<String> {
        let units: Vec<u16> = text.encode_utf16().collect();
        // SAFETY: a null allocator is the default one, and a longest length of 0 sets no limit.
        let string = unsafe { CFStringCreateMutable(std::ptr::null(), 0) };
        if string.is_null() {
            return None;
        }
        // SAFETY: string is a live mutable string of this function, and units holds that many units.
        unsafe {
            CFStringAppendCharacters(string, units.as_ptr(), units.len() as isize);
            CFStringNormalize(string, FORM_C);
        }
        // SAFETY: string is live.
        let count = unsafe { CFStringGetLength(string) };
        let mut whole = vec![0; count as usize];
        // SAFETY: whole has room for the count units of the string, which is released once and not used again.
        unsafe {
            CFStringGetCharacters(string, Range { start: 0, count }, whole.as_mut_ptr());
            CFRelease(string);
        }
        String::from_utf16(&whole).ok()
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use crate::{
        adapters::standard::StandardHostServices,
        model::{HostPolicy, native_host_profile},
        traits::{FileSystemHal, ProcessEnvHal},
    };
    use calcvba_runtime::Variant;
    use std::path::{Path, PathBuf};

    /// `Bücher`, `Süd`, `étude.txt` and `Ängste.txt` with their accents apart, as Finder stores them.
    const FOLDER: &str = "Bu\u{308}cher";
    const INNER: &str = "Su\u{308}d";
    const FILE: &str = "e\u{301}tude.txt";
    const OTHER: &str = "A\u{308}ngste.txt";

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(tag: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("calcvba-accents-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let folder = root.join(FOLDER);
            std::fs::create_dir_all(folder.join(INNER)).unwrap();
            for file in [FILE, OTHER] {
                std::fs::write(folder.join(file), b"text").unwrap();
            }
            std::fs::write(folder.join(INNER).join("a.txt"), b"").unwrap();
            Self(root)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn dir(host: &StandardHostServices, pattern: &str, attributes: i32) -> Vec<String> {
        let mut names = Vec::new();
        let mut next =
            host.dir_variant(Variant::from_string(pattern), Variant::from_i32(attributes));
        while let Some(name) = next.unwrap().as_bstr().filter(|name| !name.is_empty()) {
            names.push(name.as_str().to_string());
            next = host.dir_variant(Variant::empty(), Variant::from_i32(0));
        }
        names
    }

    fn check(host: &StandardHostServices, folder: &str, separator: char, disk: &Path) {
        let path = |name: &str| format!("{folder}{separator}{name}");
        assert_eq!(dir(host, &path("é*"), 0), ["étude.txt"]);
        // A pattern with its accents apart finds the same file.
        assert_eq!(dir(host, &path("e\u{301}*"), 0), ["étude.txt"]);
        assert_eq!(dir(host, &path("?tude.txt"), 0), ["étude.txt"]);
        assert_eq!(dir(host, &path("*.txt"), 0), ["Ängste.txt", "étude.txt"]);
        assert_eq!(dir(host, &path("étude.txt"), 0), ["étude.txt"]);
        assert_eq!(dir(host, &path("S?d"), 16), ["Süd"]);
        host.kill_variant(Variant::from_string(path("Ä*").as_str()))
            .unwrap();
        assert!(!disk.join(OTHER).exists());
        assert!(disk.join(FILE).exists());
    }

    /// A macro's text has `é` as one character, as Windows stores it in a name.
    #[test]
    fn a_name_with_its_accents_apart_is_found_and_given_whole() {
        let root = Scratch::new("own");
        let host = StandardHostServices::new(native_host_profile(), HostPolicy::native());
        let folder = root.0.join("Bücher");
        assert_eq!(
            dir(&host, &format!("{}/B?cher", root.0.display()), 16),
            ["Bücher"]
        );
        assert_eq!(
            dir(&host, &format!("{}/S?d/*", folder.display()), 0),
            ["a.txt"]
        );
        check(
            &host,
            &folder.display().to_string(),
            '/',
            &root.0.join(FOLDER),
        );
    }

    #[test]
    fn mapped_drives_give_names_whole_too() {
        let root = Scratch::new("mapped");
        let policy = HostPolicy::native().with_windows_drive_root('C', &root.0);
        let host = StandardHostServices::new(native_host_profile(), policy);
        // The letter case of an accented letter does not count there.
        assert_eq!(dir(&host, r"C:\bÜCHER\é*", 0), ["étude.txt"]);
        check(&host, r"C:\Bücher", '\\', &root.0.join(FOLDER));
    }
}
