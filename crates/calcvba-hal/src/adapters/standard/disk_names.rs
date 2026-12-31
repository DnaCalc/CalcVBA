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
