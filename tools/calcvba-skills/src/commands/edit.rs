//! Edits: SHA-256-checked text transactions over module files (rename is in
//! `rename.rs`).
//! Every edit is made in memory first and checked by the compiler; with
//! `apply` the files are written together under this user's write lock:
//! each is read again and must still hold the text the edit was made from,
//! each goes through a temporary file of its own, and each is checked once
//! more as that file replaces it; a file that changed or failed puts back
//! the files already replaced, unless they changed since. Otherwise nothing
//! is written (a dry run).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use calcvba_language_service::pretty::changed_ranges;
use calcvba_language_service::{DiagnosticSeverity, LineIndex, ModuleId, ModuleKind, Position};
use serde_json::{Map, Value, json};

use super::Args;
use super::diag;
use crate::envelope::{CommandError, code};
use crate::session::{Session, display_path, line_break_of, line_number, text_lines};
use crate::sha256::sha256_hex;
use crate::symbols::{self, Decl};

pub(super) fn not_editable(session: &Session, module: ModuleId) -> CommandError {
    CommandError::new(
        code::NOT_EDITABLE,
        format!(
            "module {} has no source file this tool can write",
            session.module_name(module)
        ),
    )
}

/// Make `new_texts` the modules' file texts, compile, and write the files
/// when `apply`; otherwise put the old texts back. A `rename` (checked by
/// the language service for the modules it edits) is refused when the
/// modules that share those modules' files would gain compile errors.
pub(super) fn commit(
    session: &mut Session,
    new_texts: BTreeMap<ModuleId, String>,
    apply: bool,
    include_diagnostics: bool,
    max_diagnostics: usize,
    rename: bool,
) -> Result<Value, CommandError> {
    let errors = |session: &Session| {
        diag::collect(session)
            .iter()
            .filter(|d| d.severity == DiagnosticSeverity::Error)
            .count()
    };
    let edited: Vec<ModuleId> = new_texts.keys().copied().collect();
    let targets = destinations(session);
    let new_texts = by_file(session, &targets, new_texts)?;
    let sharing: Vec<ModuleId> = new_texts
        .keys()
        .filter(|m| !edited.contains(m))
        .copied()
        .collect();
    let include_diagnostics = include_diagnostics || (rename && !sharing.is_empty());
    if apply && let Some(module) = new_texts.keys().find(|m| session.is_unsaved(**m)) {
        return Err(CommandError::new(
            code::UNSAVED_CHANGES,
            format!(
                "module {} has changes an editor has not saved; save them, then edit it",
                session.qualified_module(*module)
            ),
        )
        .with_details(json!({"module": session.qualified_module(*module), "file": session.file_display(*module)})));
    }
    let office = office_with(session, &new_texts)?;
    let errors_before = include_diagnostics.then(|| errors(session));
    let all_before = include_diagnostics.then(|| diag::collect_all(session));
    let mut originals = BTreeMap::new();
    for (module, text) in &new_texts {
        let file = session
            .file(*module)
            .ok_or_else(|| not_editable(session, *module))?;
        originals.insert(*module, file.text.clone());
        session.set_file_text(*module, text.clone());
    }
    let diagnostics =
        include_diagnostics.then(|| diag::summary(&diag::collect(session), max_diagnostics));
    let new_errors = all_before.map(|before| introduced(&before, &diag::collect_all(session)));
    if rename
        && !sharing.is_empty()
        && let Some(added) = new_errors.as_ref().filter(|e| !e.is_empty())
    {
        for (module, text) in &originals {
            session.set_file_text(*module, text.clone());
        }
        let names: Vec<String> = sharing
            .iter()
            .map(|m| session.qualified_module(*m))
            .collect();
        return Err(CommandError::new(
            code::RENAME_REFUSED,
            format!(
                "the renamed file is also {}, a module of another project, and there the rename adds compile errors; nothing was written",
                names.join(", ")
            ),
        )
        .with_details(json!({"sharing_modules": names, "new_errors": added})));
    }
    let written = match (apply, &office) {
        (false, _) => Ok(None),
        (true, Some(office)) => write_office(session, office).map(Some),
        (true, None) => write_all(session, &targets, &new_texts, &originals).map(|()| None),
    };
    if !apply || written.is_err() {
        for (module, text) in &originals {
            session.set_file_text(*module, text.clone());
        }
    }
    if written.is_err() {
        session.mark_stale();
    }
    if let Some(sha) = written? {
        session.office_sha256 = Some(sha);
    }
    if apply {
        if let Some(office) = office {
            // The text calcvba-office wrote, with each Attribute line where it puts it.
            for module in new_texts.keys() {
                let name = session.module_name(*module).to_string();
                if let Some(written) = office
                    .project
                    .modules
                    .iter()
                    .find(|m| m.name.eq_ignore_ascii_case(&name))
                    && session
                        .file(*module)
                        .is_some_and(|f| f.text != written.source)
                {
                    session.set_file_text(*module, written.source.clone());
                }
            }
            session.office = Some(office);
        }
        session.refresh_fingerprint();
    }
    let files: Vec<Value> = new_texts
        .iter()
        .map(|(module, text)| {
            let after = match session.file(*module) {
                Some(file) if apply => file.text.as_str(),
                _ => text.as_str(),
            };
            json!({
                "module": session.qualified_module(*module),
                "file": session.file_display(*module),
                "sha256_before": sha256_hex(originals[module].as_bytes()),
                "sha256_after": sha256_hex(after.as_bytes()),
            })
        })
        .collect();
    let mut data = json!({
        "applied": apply,
        "files": files,
    });
    if let Some(before) = errors_before {
        data["error_count_before"] = json!(before);
    }
    if let Some(diagnostics) = diagnostics {
        data["diagnostics_after"] = diagnostics;
    }
    if let Some(new_errors) = new_errors {
        data["new_errors"] = json!(new_errors);
    }
    Ok(data)
}

/// The edits grouped by the file behind each module (cvr1 0249 finding 5):
/// modules of two open projects can be one file on disk. The texts given
/// for one file must be the same (else `conflicting_edits`, nothing
/// written), and every module that file backs gets that text, so the file is
/// written once and every project holds what it holds.
fn by_file(
    session: &Session,
    targets: &BTreeMap<ModuleId, PathBuf>,
    new_texts: BTreeMap<ModuleId, String>,
) -> Result<BTreeMap<ModuleId, String>, CommandError> {
    let mut files: BTreeMap<PathBuf, ModuleId> = BTreeMap::new();
    for (module, text) in &new_texts {
        let (Some(file), Some(path)) = (session.file(*module), targets.get(module)) else {
            continue;
        };
        match files.get(path) {
            Some(first) if new_texts[first] != *text => {
                let (a, b) = (
                    session.qualified_module(*first),
                    session.qualified_module(*module),
                );
                return Err(CommandError::new(
                    code::CONFLICTING_EDITS,
                    format!(
                        "{a} and {b} are one file, {}, and the edit gives them different texts; make the change in one of them; no file was changed",
                        display_path(&file.path)
                    ),
                )
                .with_details(json!({"file": display_path(&file.path), "modules": [a, b]})));
            }
            Some(_) => {}
            None => {
                files.insert(path.clone(), *module);
            }
        }
    }
    // A module that has text its file does not (an editor's, in a shared
    // session) joins too, so an applied edit is refused (`unsaved_changes`).
    let mut out = new_texts.clone();
    for module in session.files.keys() {
        if !out.contains_key(module)
            && let Some(first) = targets.get(module).and_then(|path| files.get(path))
        {
            out.insert(*module, new_texts[first].clone());
        }
    }
    Ok(out)
}

/// The compile errors in `after` that `before` did not have, matched by
/// code and message (positions move with the edit). Both lists are every
/// error the binder finds, so an error already in the project does not hide
/// one the edit adds further on.
pub(super) fn introduced(before: &[diag::Found], after: &[diag::Found]) -> Vec<Value> {
    let key = |d: &diag::Found| (d.json["code"].clone(), d.json["message"].clone());
    let mut remaining: Vec<_> = before
        .iter()
        .filter(|d| d.severity == DiagnosticSeverity::Error)
        .map(key)
        .collect();
    let mut out = Vec::new();
    for d in after
        .iter()
        .filter(|d| d.severity == DiagnosticSeverity::Error)
    {
        let k = key(d);
        match remaining.iter().position(|r| *r == k) {
            Some(at) => {
                remaining.remove(at);
            }
            None => out.push(d.json.clone()),
        }
    }
    out
}

fn is_attribute(line: &str) -> bool {
    line.trim_start()
        .get(..10)
        .is_some_and(|p| p.eq_ignore_ascii_case("Attribute "))
}

/// The Office file with `new_texts` as its modules' code (`None` for a
/// workspace of module files). calcvba-office keeps each module's
/// `Attribute` lines, so an edit must leave them as they are.
fn office_with(
    session: &Session,
    new_texts: &BTreeMap<ModuleId, String>,
) -> Result<Option<calcvba_office::OfficeFile>, CommandError> {
    let Some(office) = &session.office else {
        return Ok(None);
    };
    let mut office = office.clone();
    for (module, text) in new_texts {
        let name = session.module_name(*module).to_string();
        let original = session.file(*module).map_or("", |f| f.text.as_str());
        let attributes = |t: &str| {
            text_lines(t)
                .filter(|l| is_attribute(l))
                .map(|l| l.trim().to_string())
                .collect::<Vec<_>>()
        };
        if attributes(text) != attributes(original) {
            return Err(CommandError::new(
                code::NOT_EDITABLE,
                format!(
                    "module {name} is inside an Office file, where its Attribute lines stay as they are; change only its code"
                ),
            ));
        }
        let kind = match session.ws.module_kind(*module) {
            Some(ModuleKind::Procedural) => calcvba_office::ModuleKind::Standard,
            Some(ModuleKind::Class) => calcvba_office::ModuleKind::Class,
            Some(ModuleKind::Document) => calcvba_office::ModuleKind::Document,
            Some(ModuleKind::Form) => calcvba_office::ModuleKind::Form,
            _ => return Err(not_editable(session, *module)),
        };
        let mut code = text_lines(text)
            .filter(|l| !is_attribute(l))
            .collect::<Vec<_>>()
            .join("\r\n");
        if text.ends_with(['\r', '\n']) {
            code.push_str("\r\n");
        }
        office
            .project
            .put_module(&name, kind, &code)
            .map_err(|e| CommandError::new(code::NOT_EDITABLE, format!("module {name}: {e}")))?;
    }
    Ok(Some(office))
}

/// Replace the Office file with `office`; the SHA-256 of the bytes written.
fn write_office(
    session: &Session,
    office: &calcvba_office::OfficeFile,
) -> Result<String, CommandError> {
    let path = session.target.path();
    let bytes = office.to_bytes().map_err(|e| {
        CommandError::new(
            code::NOT_EDITABLE,
            format!(
                "cannot write the VBA project of {}: {e}",
                display_path(path)
            ),
        )
    })?;
    let read = session.office_sha256.clone().unwrap_or_default();
    write_files(&[(path.to_path_buf(), read, &bytes)], &mut |_| Ok(()))?;
    Ok(sha256_hex(&bytes))
}

/// Replace the file at `path` with `bytes` under this user's write lock,
/// if it still holds the bytes with SHA-256 `read_sha256` (else
/// `hash_mismatch`): vbacli's checked write, for an IDE's save through
/// calcvba-service (`module.save`), so its saves and vbacli's edits never
/// interleave.
pub fn write_checked(path: &Path, read_sha256: &str, bytes: &[u8]) -> Result<(), CommandError> {
    write_checked_to(path, &write_destination(path), read_sha256, bytes)
}

/// [`write_checked`] to `target`, the [`write_destination`] of `path` the caller found the
/// modules that file backs by (cvr1 09:09 finding 4): if `path` names another file by the
/// time the write is checked, replaced or done, the write is `path_changed`.
pub fn write_checked_to(
    path: &Path,
    target: &Path,
    read_sha256: &str,
    bytes: &[u8],
) -> Result<(), CommandError> {
    write_checked_shared(path, &[], target, read_sha256, bytes)
}

/// [`write_checked_to`] for a file other modules read too, each through a path of its own in
/// `aliases` (another project's Include of it, a link to it): those modules are given the
/// written text, so each alias must name `target` as `path` does, when the write starts, just
/// before the file is replaced and once it is; else the write is `path_changed` and the file
/// is put back (cvr1 12:19 finding 4).
pub fn write_checked_shared(
    path: &Path,
    aliases: &[PathBuf],
    target: &Path,
    read_sha256: &str,
    bytes: &[u8],
) -> Result<(), CommandError> {
    write_files_to(
        &[FileWrite {
            path: path.to_path_buf(),
            aliases: aliases.to_vec(),
            target: target.to_path_buf(),
            read: read_sha256.to_string(),
            bytes,
        }],
        &mut |_| Ok(()),
    )
}

/// Publish a complete new module file under the edit lock. If another writer
/// created the path, the link fails and that file is left in place.
pub fn write_new(path: &Path, bytes: &[u8]) -> Result<(), CommandError> {
    let io_error = |error| {
        CommandError::new(
            code::IO_ERROR,
            format!("cannot create `{}`: {error}", path.display()),
        )
    };
    let _lock = WriteLock::acquire()?;
    let staged = stage(path, bytes).map_err(io_error)?;
    let result = std::fs::hard_link(&staged, path);
    let _ = std::fs::remove_file(staged);
    result.map_err(io_error)
}

/// One file a checked write replaces.
struct FileWrite<'a> {
    /// The path the edit names, for messages and `before_replace`.
    path: PathBuf,
    /// The other paths modules given this file's text read it by: each must name `target` as
    /// `path` does.
    aliases: Vec<PathBuf>,
    /// The file replaced ([`write_destination`] of `path` when the edit was made).
    target: PathBuf,
    /// The SHA-256 of the bytes the edit was made from.
    read: String,
    bytes: &'a [u8],
}

/// The file a write to `path` replaces, which is also the identity of the
/// modules that one file backs: the file a symlink names (cvr1 06:00
/// finding 2). Grouping, staging, the hash checks and the replace all use
/// it, so a save through a link writes the file and leaves the link, and
/// every path to that file reads what was written.
pub fn write_destination(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// Write every module file, each to the file `targets` found it backs by.
fn write_all(
    session: &Session,
    targets: &BTreeMap<ModuleId, PathBuf>,
    texts: &BTreeMap<ModuleId, String>,
    originals: &BTreeMap<ModuleId, String>,
) -> Result<(), CommandError> {
    // Modules backed by one file carry one text (`by_file`): write it once, through the first
    // module's path, the others' paths being its aliases.
    let mut files: Vec<FileWrite<'_>> = Vec::new();
    for (module, text) in texts {
        let (Some(file), Some(target)) = (session.file(*module), targets.get(module)) else {
            continue;
        };
        match files.iter_mut().find(|write| write.target == *target) {
            Some(write) => {
                if write.path != file.path && !write.aliases.contains(&file.path) {
                    write.aliases.push(file.path.clone());
                }
            }
            None => files.push(FileWrite {
                path: file.path.clone(),
                aliases: Vec::new(),
                target: target.clone(),
                read: sha256_hex(originals[module].as_bytes()),
                bytes: text.as_bytes(),
            }),
        }
    }
    write_files_to(&files, &mut |_| Ok(()))
}

/// The file each module's file path names now ([`write_destination`]): one identity for
/// grouping the modules one file backs and for writing it (cvr1 09:09 finding 4).
fn destinations(session: &Session) -> BTreeMap<ModuleId, PathBuf> {
    session
        .files
        .iter()
        .map(|(module, file)| (*module, write_destination(&file.path)))
        .collect()
}

/// A new file's bytes written beside the file they replace.
struct Staged {
    /// The path the edit names, for messages and `before_replace`.
    path: PathBuf,
    /// The other paths that must name `target` ([`FileWrite::aliases`]).
    aliases: Vec<PathBuf>,
    /// The file replaced (`write_destination`).
    target: PathBuf,
    temp: PathBuf,
    /// The file's bytes before the edit, to put back if a later file fails.
    original: Vec<u8>,
    /// The SHA-256 of the bytes the edit was made from.
    read: String,
    /// The SHA-256 of the bytes this edit puts in the file.
    installed: String,
}

/// Why a staged file did not replace its target.
enum NotReplaced {
    /// The file no longer holds the bytes expected (SHA-256 of what it holds).
    Changed(String),
    /// Two saves by another writer met the replace: the file holds one
    /// (SHA-256 `actual`) and `kept`, beside it, the other. Only Linux's
    /// exchange (`swap_in`) keeps both.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    Kept {
        actual: String,
        kept: PathBuf,
    },
    Io(std::io::Error),
    /// `path` (the edit's or an alias) names another file now (`write_destination`) than
    /// `target`, the one staged for.
    Moved {
        path: PathBuf,
        target: PathBuf,
        now: PathBuf,
    },
}

/// Replace each `(path, sha256 of the bytes the edit was made from, new
/// bytes)` under this user's write lock. Every file is read first and must
/// still hold the bytes the edit was made from; the new bytes are staged in
/// temporary files of this process's own; then each file is checked again
/// immediately before it is replaced (cvr1 0249 finding 2), so a save made
/// while the edit stages is never overwritten. If a file changed or cannot
/// be replaced, the files already replaced are put back, each only if it
/// still holds what this edit wrote (a save made since then stays), and any
/// not put back are named. `before_replace` runs just before each replace
/// and each putting back (tests: a save at that moment, or a failure).
///
/// On Linux the replace itself is conditional: the new file is exchanged
/// with the target and the file exchanged out is checked, so a save landing
/// between the check and the replace is swapped back. Elsewhere (and on a
/// Linux filesystem without exchange) a save by a program that does not take
/// the write lock, in the moment between the last check and the rename, can
/// still be replaced; an IDE saving through calcvba-service's `module.save`
/// takes it.
fn write_files(
    files: &[(PathBuf, String, &[u8])],
    before_replace: &mut dyn FnMut(&Path) -> std::io::Result<()>,
) -> Result<(), CommandError> {
    let files: Vec<FileWrite<'_>> = files
        .iter()
        .map(|(path, read, bytes)| FileWrite {
            path: path.clone(),
            aliases: Vec::new(),
            target: write_destination(path),
            read: read.clone(),
            bytes,
        })
        .collect();
    write_files_to(&files, before_replace)
}

/// The file `path` names now, when it is not `target`.
fn moved(path: &Path, target: &Path) -> Option<PathBuf> {
    let now = write_destination(path);
    (now != target).then_some(now)
}

/// The first of `path` and `aliases` that names another file than `target` now, and that file.
fn first_moved<'p>(
    path: &'p Path,
    aliases: &'p [PathBuf],
    target: &Path,
) -> Option<(&'p Path, PathBuf)> {
    std::iter::once(path)
        .chain(aliases.iter().map(PathBuf::as_path))
        .find_map(|path| moved(path, target).map(|now| (path, now)))
}

/// The first of `staged` whose path or an alias of it names another file than its target now.
fn any_moved(staged: &[Staged]) -> Option<(&Staged, NotReplaced)> {
    staged.iter().find_map(|file| {
        first_moved(&file.path, &file.aliases, &file.target).map(|(path, now)| {
            let (path, target) = (path.to_path_buf(), file.target.clone());
            (file, NotReplaced::Moved { path, target, now })
        })
    })
}

/// [`write_files`] for `(path, target, sha256 read, new bytes)`, `target` being the file the
/// caller found `path` names ([`write_destination`]). Each path must still name its target
/// when the write starts, just before its file is replaced, and once every file is replaced
/// (cvr1 09:09 finding 4: a link retargeted meanwhile); else the files replaced are put back
/// and the write is `path_changed`.
fn write_files_to(
    files: &[FileWrite<'_>],
    before_replace: &mut dyn FnMut(&Path) -> std::io::Result<()>,
) -> Result<(), CommandError> {
    let _lock = WriteLock::acquire()?;
    for FileWrite {
        path,
        aliases,
        target,
        ..
    } in files
    {
        if let Some((path, now)) = first_moved(path, aliases, target) {
            return Err(path_changed(path, target, &now, &[]));
        }
    }
    let mut originals = Vec::new();
    for FileWrite {
        path, target, read, ..
    } in files
    {
        let current = std::fs::read(target).map_err(|e| {
            CommandError::new(
                code::IO_ERROR,
                format!(
                    "cannot read {}: {e}; no file was changed",
                    display_path(path)
                ),
            )
        })?;
        let actual = sha256_hex(&current);
        if !actual.eq_ignore_ascii_case(read) {
            return Err(changed_on_disk(path, read, &actual, &[]));
        }
        originals.push(current);
    }
    let mut staged: Vec<Staged> = Vec::new();
    for (write, original) in files.iter().zip(originals) {
        let FileWrite {
            path,
            aliases,
            target,
            read,
            bytes,
        } = write;
        match stage(target, bytes) {
            Ok(temp) => staged.push(Staged {
                path: path.clone(),
                aliases: aliases.clone(),
                target: target.clone(),
                temp,
                original,
                read: read.clone(),
                installed: sha256_hex(bytes),
            }),
            Err(error) => {
                for file in &staged {
                    let _ = std::fs::remove_file(&file.temp);
                }
                return Err(CommandError::new(
                    code::IO_ERROR,
                    format!(
                        "cannot write {}: {error}; no file was changed",
                        display_path(path)
                    ),
                ));
            }
        }
    }
    for (at, file) in staged.iter().enumerate() {
        let ready = match before_replace(&file.path) {
            Err(e) => Err((file, NotReplaced::Io(e))),
            Ok(()) => any_moved(&staged[..=at]).map_or(Ok(()), Err),
        };
        let replaced = match ready {
            Ok(()) => {
                replace_if(&file.temp, &file.target, &file.read).map_err(|failed| (file, failed))
            }
            Err(failed) => {
                let _ = std::fs::remove_file(&file.temp);
                Err(failed)
            }
        };
        if let Err((failing, failed)) = replaced {
            return Err(undo(&staged, at, failing, failed, before_replace));
        }
    }
    // Every file is replaced: each path must still name the file it replaced.
    if let Some((failing, failed)) = any_moved(&staged) {
        return Err(undo(&staged, staged.len(), failing, failed, before_replace));
    }
    Ok(())
}

/// The error for `failed`, at the staged file `failing`, after the files before `staged[at]`,
/// which this edit replaced, are put back (each only while it holds what the edit wrote) and
/// the staged files after it removed.
fn undo(
    staged: &[Staged],
    at: usize,
    failing: &Staged,
    failed: NotReplaced,
    before_replace: &mut dyn FnMut(&Path) -> std::io::Result<()>,
) -> CommandError {
    let (path, read) = (failing.path.as_path(), failing.read.as_str());
    for rest in staged.iter().skip(at + 1) {
        let _ = std::fs::remove_file(&rest.temp);
    }
    let mut kept = Vec::new();
    for done in &staged[..at.min(staged.len())] {
        let restored = match before_replace(&done.path) {
            Ok(()) => stage(&done.target, &done.original)
                .map_err(NotReplaced::Io)
                .and_then(|temp| replace_if(&temp, &done.target, &done.installed)),
            Err(e) => Err(NotReplaced::Io(e)),
        };
        match restored {
            Ok(()) => {}
            Err(NotReplaced::Changed(actual)) => kept.push(json!({
                "file": display_path(&done.path),
                "error": format!("changed since this edit wrote it (sha256 {actual}); left as it is"),
            })),
            Err(NotReplaced::Kept { actual, kept: other }) => kept.push(json!({
                "file": display_path(&done.path),
                "error": format!(
                    "saved twice while it was put back: it holds one save (sha256 {actual}) and the other is in {}",
                    display_path(&other)
                ),
                "recovery": [display_path(&other)],
            })),
            Err(NotReplaced::Io(e)) => {
                kept.push(json!({"file": display_path(&done.path), "error": e.to_string()}))
            }
            Err(NotReplaced::Moved { .. }) => {
                unreachable!("putting a file back replaces its own target")
            }
        }
    }
    match failed {
        NotReplaced::Changed(actual) => changed_on_disk(path, read, &actual, &kept),
        NotReplaced::Kept {
            actual,
            kept: other,
        } => saved_twice(path, read, &actual, &other, &kept),
        NotReplaced::Io(error) => {
            let message = format!("cannot write {}: {error}", display_path(path));
            with_kept(CommandError::new(code::IO_ERROR, message), &kept)
        }
        NotReplaced::Moved {
            path: moved,
            target,
            now,
        } => path_changed(&moved, &target, &now, &kept),
    }
}

/// `path_changed` (cvr1 09:09 finding 4): `path` names `now`, not `target`, the file the edit
/// was made from and wrote to, with the files already replaced that could not be put back.
fn path_changed(path: &Path, target: &Path, now: &Path, kept: &[Value]) -> CommandError {
    let error = CommandError::new(
        code::PATH_CHANGED,
        format!(
            "{} names another file than it did when the edit was made ({}, not {})",
            display_path(path),
            display_path(now),
            display_path(target)
        ),
    );
    let mut error = with_kept(error, kept);
    error.message.push_str("; read it again");
    let mut details = json!({
        "file": display_path(path),
        "expected_target": display_path(target),
        "actual_target": display_path(now),
    });
    if let Some(not_restored) = error.details.take() {
        details["not_restored"] = not_restored["not_restored"].clone();
    }
    error.with_details(details)
}

/// `hash_mismatch` for a file that no longer holds the bytes the edit was
/// made from, with the files already replaced that could not be put back.
fn changed_on_disk(path: &Path, read: &str, actual: &str, kept: &[Value]) -> CommandError {
    let error = CommandError::new(
        code::HASH_MISMATCH,
        format!(
            "{} changed on disk since it was read (sha256 {actual}, read {read})",
            display_path(path)
        ),
    );
    let mut error = with_kept(error, kept);
    error.message.push_str("; read it again");
    let mut details = json!({"file": display_path(path), "expected": read, "actual": actual});
    if let Some(not_restored) = error.details.take() {
        details["not_restored"] = not_restored["not_restored"].clone();
    }
    error.with_details(details)
}

/// `hash_mismatch` for a file another writer saved twice while it was
/// replaced (cvr1 06:00 finding 3): the edit's bytes are not in it, it holds
/// one of the saves, and the other is kept at `other`, named in
/// `details.recovery`, for the user to compare.
fn saved_twice(
    path: &Path,
    read: &str,
    actual: &str,
    other: &Path,
    kept: &[Value],
) -> CommandError {
    let mut message = format!(
        "{} was saved twice by another program while this edit replaced it: it holds one save \
         (sha256 {actual}, read {read}) and the other is in {}; this edit is not in it",
        display_path(path),
        display_path(other)
    );
    let names: Vec<&str> = kept.iter().filter_map(|k| k["file"].as_str()).collect();
    if !names.is_empty() {
        message.push_str(&format!(
            "; {} already had the edit and could not be put back",
            names.join(", ")
        ));
    }
    message.push_str("; compare the two saves and read it again");
    let mut details = json!({
        "file": display_path(path),
        "expected": read,
        "actual": actual,
        "recovery": [display_path(other)],
    });
    if !kept.is_empty() {
        details["not_restored"] = json!(kept);
    }
    CommandError::new(code::HASH_MISMATCH, message).with_details(details)
}

/// Says whether every file is as it was before the edit, or names those
/// that already had it and could not be put back.
fn with_kept(mut error: CommandError, kept: &[Value]) -> CommandError {
    if kept.is_empty() {
        error.message.push_str("; no file was changed");
        return error;
    }
    let names: Vec<&str> = kept.iter().filter_map(|k| k["file"].as_str()).collect();
    error.message.push_str(&format!(
        "; {} already had the edit and could not be put back",
        names.join(", ")
    ));
    error.with_details(json!({"not_restored": kept}))
}

/// Put the staged `temp` in place of `path` if `path` still holds the bytes
/// with SHA-256 `expected`. The temporary file is gone afterwards, except
/// when it holds another writer's save (an exchange that could not be
/// undone, or two saves that met the replace): then the error names it.
fn replace_if(temp: &Path, path: &Path, expected: &str) -> Result<(), NotReplaced> {
    let discard = |error: NotReplaced| {
        let _ = std::fs::remove_file(temp);
        error
    };
    let current = std::fs::read(path).map_err(|e| discard(NotReplaced::Io(e)))?;
    let actual = sha256_hex(&current);
    if !actual.eq_ignore_ascii_case(expected) {
        return Err(discard(NotReplaced::Changed(actual)));
    }
    #[cfg(target_os = "linux")]
    if let Some(done) = swap_in(temp, path, expected, &mut |_| {}) {
        return done;
    }
    std::fs::rename(temp, path).map_err(|e| discard(NotReplaced::Io(e)))
}

/// The moments inside `swap_in` where another writer's save can land
/// (tests make one there).
#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SwapMoment {
    /// Just after the staged file was exchanged in.
    Exchanged,
    /// Just before a save found in the exchange is given back.
    GivingBack,
}

/// Linux's conditional replace: exchange `temp` with `path`, then check the
/// file exchanged out; if it is not the one with SHA-256 `expected` (a save
/// landed after the last check), exchange it back. The exchange back is
/// made only while `path` still holds this edit's bytes, and the file it
/// brings out is deleted only if it is this edit's (cvr1 06:00 finding 3):
/// when a second save met the replace, both saves stay, one in `path` and
/// the other in `temp` (`NotReplaced::Kept`). `None` where the filesystem
/// cannot exchange (the caller renames).
#[cfg(target_os = "linux")]
fn swap_in(
    temp: &Path,
    path: &Path,
    expected: &str,
    moment: &mut dyn FnMut(SwapMoment),
) -> Option<Result<(), NotReplaced>> {
    let digest = |p: &Path| std::fs::read(p).map(|bytes| sha256_hex(&bytes));
    let staged = match digest(temp) {
        Ok(staged) => staged,
        Err(e) => {
            let _ = std::fs::remove_file(temp);
            return Some(Err(NotReplaced::Io(e)));
        }
    };
    let holds_staged = |p: &Path| digest(p).is_ok_and(|sha| sha.eq_ignore_ascii_case(&staged));
    // Both saves stay: `path` holds one and `temp` the other.
    let kept = || NotReplaced::Kept {
        actual: digest(path).unwrap_or_default(),
        kept: temp.to_path_buf(),
    };
    match exchange(temp, path) {
        Ok(()) => {}
        Err(e)
            if matches!(
                e.raw_os_error(),
                Some(libc::EINVAL | libc::ENOSYS | libc::EOPNOTSUPP)
            ) =>
        {
            return None;
        }
        Err(e) => {
            let _ = std::fs::remove_file(temp);
            return Some(Err(NotReplaced::Io(e)));
        }
    }
    moment(SwapMoment::Exchanged);
    // `temp` now holds what `path` held at the moment of the exchange.
    let displaced = digest(temp);
    if let Ok(actual) = &displaced
        && actual.eq_ignore_ascii_case(expected)
    {
        let _ = std::fs::remove_file(temp);
        return Some(Ok(()));
    }
    // Another writer saved after the check: give its file back, if `path`
    // still holds this edit's bytes (a second save may have replaced them).
    if !holds_staged(path) {
        return Some(Err(kept()));
    }
    moment(SwapMoment::GivingBack);
    if let Err(e) = exchange(temp, path) {
        return Some(Err(NotReplaced::Io(std::io::Error::other(format!(
            "{} changed while it was replaced and cannot be put back ({e}); its saved bytes are in {}",
            display_path(path),
            display_path(temp)
        )))));
    }
    // `temp` holds this edit's bytes again, unless a save landed between
    // the check and the exchange back: then it holds that save.
    if !holds_staged(temp) {
        return Some(Err(kept()));
    }
    let _ = std::fs::remove_file(temp);
    Some(Err(match displaced {
        Ok(actual) => NotReplaced::Changed(actual),
        Err(e) => NotReplaced::Io(e),
    }))
}

/// Swap two directory entries in one step (`renameat2` with
/// `RENAME_EXCHANGE`); EINVAL where the filesystem cannot.
#[cfg(target_os = "linux")]
fn exchange(a: &Path, b: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt as _;
    let c = |p: &Path| {
        std::ffi::CString::new(p.as_os_str().as_bytes())
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))
    };
    let (a, b) = (c(a)?, c(b)?);
    // SAFETY: both paths are NUL-terminated strings that outlive the call.
    let result = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            a.as_ptr(),
            libc::AT_FDCWD,
            b.as_ptr(),
            libc::RENAME_EXCHANGE,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// Write `bytes` to a new temporary file beside `path`, named for this
/// process and made only if no file has that name, so no other writer
/// shares it.
fn stage(path: &Path, bytes: &[u8]) -> std::io::Result<PathBuf> {
    use std::io::Write as _;
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    loop {
        let mut temp = path.as_os_str().to_owned();
        temp.push(format!(
            ".{}-{}.vbacli-tmp",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let temp = PathBuf::from(temp);
        let mut file = match std::fs::File::options()
            .write(true)
            .create_new(true)
            .open(&temp)
        {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        };
        return match file.write_all(bytes).and_then(|()| file.sync_all()) {
            Ok(()) => Ok(temp),
            Err(e) => {
                drop(file);
                let _ = std::fs::remove_file(&temp);
                Err(e)
            }
        };
    }
}

/// This user's lock on writing module and Office files, held while an edit
/// reads its files again and replaces them, so two edits (from vbacli, the
/// MCP server or calcvba-service) never interleave. Released when dropped.
pub struct WriteLock {
    _file: std::fs::File,
}

impl WriteLock {
    /// Wait for the lock and take it.
    pub fn acquire() -> Result<Self, CommandError> {
        let cannot = |e: String| {
            CommandError::new(
                code::IO_ERROR,
                format!("cannot take the write lock: {e}; no file was changed"),
            )
        };
        let path = crate::service::private_dir()
            .map_err(cannot)?
            .join("edit.lock");
        let file = std::fs::File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .map_err(|e| cannot(format!("{}: {e}", path.display())))?;
        file.lock()
            .map_err(|e| cannot(format!("{}: {e}", path.display())))?;
        Ok(Self { _file: file })
    }
}

/// `text` with LF (and CRLF) line breaks turned into the file's `eol`, CRLF
/// or CR; text for an LF file is written as given.
fn adapt(text: &str, eol: &str) -> String {
    if eol == "\n" {
        text.to_string()
    } else {
        text.replace("\r\n", "\n").replace('\n', eol)
    }
}

/// The byte ranges of a text's lines, without their line breaks (CRLF, CR
/// or LF).
fn line_bounds(text: &str) -> Vec<(usize, usize)> {
    let mut start = 0;
    calcvba_syntax::lines::split_inclusive(text)
        .map(|line| {
            let bounds = (start, start + line.trim_end_matches(['\r', '\n']).len());
            start += line.len();
            bounds
        })
        .collect()
}

/// One transaction operation's fields.
struct Op<'a> {
    index: usize,
    fields: &'a Map<String, Value>,
}

impl Op<'_> {
    fn str(&self, key: &str) -> Option<&str> {
        self.fields.get(key).and_then(Value::as_str)
    }
    fn need(&self, key: &str) -> Result<&str, CommandError> {
        self.str(key)
            .ok_or_else(|| CommandError::invalid(format!("operation {} needs `{key}`", self.index)))
    }
    fn int(&self, key: &str) -> Result<i64, CommandError> {
        let value = self.fields.get(key);
        value
            .and_then(Value::as_i64)
            .or_else(|| {
                value
                    .and_then(Value::as_str)
                    .and_then(|s| s.trim().parse().ok())
            })
            .ok_or_else(|| {
                CommandError::invalid(format!("operation {} needs integer `{key}`", self.index))
            })
    }
    fn flag(&self, key: &str) -> bool {
        match self.fields.get(key) {
            Some(Value::Bool(b)) => *b,
            Some(Value::String(s)) => s.eq_ignore_ascii_case("true"),
            _ => false,
        }
    }
}

const OP_KINDS: &[&str] = &[
    "replace_text",
    "insert_text",
    "replace_span",
    "set_content",
    "replace_member",
    "insert_member",
    "delete_member",
];

pub fn transaction(session: &mut Session, args: &Args) -> Result<Value, CommandError> {
    let Some(Value::Array(operations)) = args.value("operations") else {
        return Err(CommandError::invalid(
            "`operations` must be an array of objects",
        ));
    };
    if operations.is_empty() {
        return Err(CommandError::invalid("`operations` is empty"));
    }
    if let Some(Value::Object(expected)) = args.value("expected_file_hashes") {
        for (key, sha) in expected {
            let module = session.find_module(key)?;
            check_hash(session, module, sha.as_str().unwrap_or_default())?;
        }
    }
    let mut texts: BTreeMap<ModuleId, String> = BTreeMap::new();
    let mut reports = Vec::new();
    for (index, operation) in operations.iter().enumerate() {
        let Some(fields) = operation.as_object() else {
            return Err(CommandError::invalid(format!(
                "operation {index} is not an object"
            )));
        };
        let op = Op { index, fields };
        let report = apply_op(session, &mut texts, &op).map_err(|mut e| {
            let mut details = e.details.take().unwrap_or_else(|| json!({}));
            details["operation"] = json!(index);
            e.message = format!("operation {index}: {}", e.message);
            e.with_details(details)
        })?;
        reports.push(report);
    }
    texts.retain(|module, text| session.file(*module).is_some_and(|f| &f.text != text));
    let listed = args
        .flag("pretty_list", true)
        .then(|| pretty_list(session, &mut texts));
    let apply = args.flag("apply", true);
    let include = args.flag("include_diagnostics", true);
    let max = args.int("max_diagnostics").unwrap_or(20).max(1) as usize;
    let mut outcome = commit(session, texts, apply, include, max, false)?;
    outcome["operations"] = json!(reports);
    if let Some(listed) = listed {
        outcome["pretty_listed"] = json!(listed);
    }
    Ok(outcome)
}

/// Pretty-list what the operations changed, as the VBE lists text given
/// through `CodeModule.AddFromString`, `InsertLines` or `ReplaceLine`: the
/// lines of each module they changed and, for a name those lines declare,
/// its uses in every module file. Returns the modules whose text the
/// listing changed.
fn pretty_list(session: &Session, texts: &mut BTreeMap<ModuleId, String>) -> Vec<String> {
    let before = session.ws.current_solution();
    let mut next = before.clone();
    let mut changed = Vec::new();
    for (module, file_text) in texts.iter() {
        let Some(file) = session.file(*module) else {
            continue;
        };
        let module_text = file.module_text_of(file_text);
        let old = before.module_text(*module).unwrap_or("");
        changed.push((*module, changed_ranges(old, &module_text)));
        let version = before.module_version(*module).unwrap_or(0) + 1;
        if let Ok(with_text) = next.with_module_text(*module, &module_text, version) {
            next = with_text;
        }
    }
    let mut done: Vec<ModuleId> = Vec::new();
    for (module, ranges) in changed {
        // A file two projects include is listed once, for each module of it
        // with the same text.
        let listed = next.linked_modules(module).iter().any(|other| {
            done.contains(other) && next.module_text(*other) == next.module_text(module)
        });
        if !listed {
            next = next.with_pretty_listing(module, &ranges).0;
        }
        done.push(module);
    }
    let mut listed = Vec::new();
    for (module, file) in &session.files {
        let file_text = texts.get(module).unwrap_or(&file.text);
        let Some(module_text) = next.module_text(*module) else {
            continue;
        };
        if file.module_text_of(file_text) == module_text {
            continue;
        }
        if let Some(new_text) = file_text_with(file_text, file.header_lines, module_text) {
            texts.insert(*module, new_text);
            listed.push(session.qualified_module(*module));
        }
    }
    listed.sort();
    listed
}

/// `file_text` with its module text (the lines after `header_lines`)
/// replaced by `module_text` line by line, each file line keeping its line
/// end. `None` when the two have different line counts.
fn file_text_with(file_text: &str, header_lines: u32, module_text: &str) -> Option<String> {
    if header_lines == 0 {
        return Some(module_text.to_string());
    }
    let file_lines: Vec<&str> = calcvba_syntax::lines::split_inclusive(file_text).collect();
    // The module text's lines as `split` gives them: an empty one after a
    // final line break.
    let mut module_lines: Vec<&str> = text_lines(module_text).collect();
    if module_text.is_empty() || module_text.ends_with(['\r', '\n']) {
        module_lines.push("");
    }
    let header = header_lines as usize;
    let body = file_lines.len().checked_sub(header)?;
    let trailing = module_lines.len() - body;
    if trailing > 1 || (trailing == 1 && !module_lines[body].is_empty()) {
        return None;
    }
    let mut out: String = file_lines[..header].concat();
    for (line, new_content) in file_lines[header..].iter().zip(&module_lines) {
        let content = line.trim_end_matches(['\r', '\n']);
        out.push_str(new_content);
        out.push_str(&line[content.len()..]);
    }
    Some(out)
}

fn check_hash(session: &Session, module: ModuleId, expected: &str) -> Result<(), CommandError> {
    let file = session
        .file(module)
        .ok_or_else(|| not_editable(session, module))?;
    let actual = file.sha256();
    if !actual.eq_ignore_ascii_case(expected.trim()) {
        return Err(CommandError::new(
            code::HASH_MISMATCH,
            format!(
                "{} changed since it was read (sha256 {actual}, expected {expected}); read it again",
                display_path(&file.path)
            ),
        )
        .with_details(json!({
            "file": display_path(&file.path),
            "expected": expected,
            "actual": actual,
        })));
    }
    Ok(())
}

/// The single declaration a member operation names; `member_kind` picks one
/// accessor of a property.
fn member(session: &Session, op: &Op<'_>) -> Result<Decl, CommandError> {
    let symbol = op.need("symbol")?;
    let mut decls = symbols::resolve(session, symbol)?;
    if let Some(kind) = op.str("member_kind") {
        decls.retain(|d| d.kind.eq_ignore_ascii_case(kind));
    }
    match decls.len() {
        1 if decls[0].kind != "module" => Ok(decls.remove(0)),
        1 => Err(CommandError::invalid(format!(
            "`{symbol}` is a module; name a member"
        ))),
        0 => Err(CommandError::new(
            code::SYMBOL_NOT_FOUND,
            format!(
                "`{symbol}` has no {} accessor",
                op.str("member_kind").unwrap_or("")
            ),
        )),
        _ => Err(CommandError::new(
            code::SYMBOL_AMBIGUOUS,
            format!("`{symbol}` has several accessors; add member_kind"),
        )
        .with_details(json!({
            "candidates": decls.iter().map(|d| symbols::candidate(session, d)).collect::<Vec<_>>()
        }))),
    }
}

/// A member's whole lines in its file's original text.
fn member_text(session: &Session, decl: &Decl) -> Result<String, CommandError> {
    let file = session
        .file(decl.module)
        .ok_or_else(|| not_editable(session, decl.module))?;
    let (first, _) = session.file_position(decl.module, decl.range.start);
    let (last, _) = session.file_position(decl.module, decl.range.end);
    let bounds = line_bounds(&file.text);
    let start = bounds.get(first as usize - 1).map(|b| b.0).unwrap_or(0);
    let end = bounds
        .get(last as usize - 1)
        .map(|b| b.1)
        .unwrap_or(file.text.len());
    Ok(file.text[start..end].to_string())
}

/// The one place `needle` occurs in `text`.
fn find_unique(text: &str, needle: &str, what: &str) -> Result<usize, CommandError> {
    if needle.is_empty() {
        return Err(CommandError::invalid(format!("{what} is empty")));
    }
    let found: Vec<usize> = text.match_indices(needle).map(|(at, _)| at).collect();
    match found.len() {
        1 => Ok(found[0]),
        0 => Err(CommandError::new(
            code::TEXT_NOT_FOUND,
            format!(
                "{what} is not in the file; read it again (ctx.member_source, ctx.read_window) and copy it exactly"
            ),
        )),
        n => Err(CommandError::new(
            code::TEXT_AMBIGUOUS,
            format!("{what} occurs {n} times; include more context or set replace_all"),
        )
        .with_details(json!({
            "lines": found.iter().map(|at| line_number(text, *at)).collect::<Vec<_>>()
        }))),
    }
}

fn apply_op(
    session: &Session,
    texts: &mut BTreeMap<ModuleId, String>,
    op: &Op<'_>,
) -> Result<Value, CommandError> {
    let kind = op
        .str("kind")
        .or_else(|| op.str("operation"))
        .or_else(|| op.str("type"))
        .unwrap_or("");
    if !OP_KINDS.contains(&kind) {
        return Err(CommandError::invalid(format!(
            "`kind` must be one of {}, not `{kind}`",
            OP_KINDS.join(", ")
        )));
    }
    let decl = if matches!(kind, "replace_member" | "delete_member") {
        Some(member(session, op)?)
    } else {
        None
    };
    let module = match &decl {
        Some(decl) => decl.module,
        None => {
            let target = op
                .str("file_path")
                .or_else(|| op.str("file"))
                .or_else(|| op.str("module"))
                .ok_or_else(|| {
                    CommandError::invalid(format!("operation {} needs `file_path`", op.index))
                })?;
            session.find_module(target)?
        }
    };
    let file = session
        .file(module)
        .ok_or_else(|| not_editable(session, module))?;
    if let Some(expected) = op.str("expected_sha256") {
        check_hash(session, module, expected)?;
    }
    let eol = line_break_of(&file.text);
    let mut text = texts
        .get(&module)
        .cloned()
        .unwrap_or_else(|| file.text.clone());
    let mut changed_at = 0usize;
    let mut count = 1usize;
    match kind {
        "replace_text" => {
            let old = adapt(op.need("old_text")?, eol);
            let new = adapt(op.need("new_text")?, eol);
            if op.flag("replace_all") {
                count = text.matches(&old).count();
                if count == 0 || old.is_empty() {
                    return Err(CommandError::new(
                        code::TEXT_NOT_FOUND,
                        "old_text is not in the file; read it again and copy it exactly",
                    ));
                }
                changed_at = text.find(&old).unwrap_or(0);
                text = text.replace(&old, &new);
            } else {
                let at = find_unique(&text, &old, "old_text")?;
                text.replace_range(at..at + old.len(), &new);
                changed_at = at;
            }
        }
        "insert_text" => {
            let anchor = adapt(op.need("anchor_text")?, eol);
            let insert = adapt(op.need("insert_text")?, eol);
            let at = find_unique(&text, &anchor, "anchor_text")?;
            let at = if op.str("position") == Some("before") {
                at
            } else {
                at + anchor.len()
            };
            text.insert_str(at, &insert);
            changed_at = at;
        }
        "replace_span" => {
            let index = LineIndex::new(&text);
            let offset = |line: i64, column: i64| -> Result<usize, CommandError> {
                if line < 1 || column < 1 || line > index.line_count() as i64 + 1 {
                    return Err(CommandError::new(
                        code::POSITION_OUT_OF_RANGE,
                        format!("line {line}, column {column} is outside the file"),
                    ));
                }
                Ok(index.offset(Position::new(line as u32 - 1, column as u32 - 1)) as usize)
            };
            let start = offset(op.int("start_line")?, op.int("start_column")?)?;
            let end = offset(op.int("end_line")?, op.int("end_column")?)?;
            if end < start {
                return Err(CommandError::invalid("the span ends before it starts"));
            }
            if let Some(expected) = op.str("expected_text")
                && text[start..end] != adapt(expected, eol)
            {
                return Err(CommandError::new(
                    code::TEXT_NOT_FOUND,
                    format!("the span holds `{}`, not expected_text", &text[start..end]),
                ));
            }
            text.replace_range(start..end, &adapt(op.need("new_text")?, eol));
            changed_at = start;
        }
        "set_content" => {
            text = adapt(op.need("new_content")?, eol);
        }
        "replace_member" | "delete_member" => {
            let decl = decl
                .as_ref()
                .expect("member operations resolve a declaration");
            let old = member_text(session, decl)?;
            let at = find_unique(&text, &old, "the member's text")?;
            if kind == "replace_member" {
                let new = adapt(op.need("new_text")?.trim_end_matches(['\r', '\n']), eol);
                text.replace_range(at..at + old.len(), &new);
            } else {
                // The member's lines, their line break and one blank line after.
                let mut end = at + old.len();
                if text[end..].starts_with(eol) {
                    end += eol.len();
                }
                if text[end..].starts_with(eol) {
                    end += eol.len();
                }
                text.replace_range(at..end, "");
            }
            changed_at = at;
        }
        "insert_member" => {
            let new = adapt(op.need("new_text")?.trim_end_matches(['\r', '\n']), eol);
            let place = op
                .str("after")
                .map(|s| (s, true))
                .or(op.str("before").map(|s| (s, false)));
            match place {
                Some((symbol, after)) => {
                    let mut decls = symbols::resolve(session, symbol)?;
                    decls.retain(|d| d.module == module);
                    let Some(anchor) = (if after { decls.last() } else { decls.first() }) else {
                        return Err(CommandError::new(
                            code::SYMBOL_NOT_FOUND,
                            format!("`{symbol}` is not in this module"),
                        ));
                    };
                    let old = member_text(session, anchor)?;
                    let at = find_unique(&text, &old, "the anchor member's text")?;
                    if after {
                        let insert = format!("{eol}{eol}{new}");
                        text.insert_str(at + old.len(), &insert);
                        changed_at = at + old.len() + 2 * eol.len();
                    } else {
                        text.insert_str(at, &format!("{new}{eol}{eol}"));
                        changed_at = at;
                    }
                }
                None => {
                    let trimmed = text.trim_end_matches(['\r', '\n']).len();
                    text.truncate(trimmed);
                    changed_at = trimmed + 2 * eol.len();
                    text.push_str(&format!("{eol}{eol}{new}{eol}"));
                }
            }
        }
        _ => unreachable!("kinds are checked above"),
    }
    let line = line_number(&text, changed_at);
    texts.insert(module, text);
    let mut report = json!({
        "index": op.index,
        "kind": kind,
        "module": session.qualified_module(module),
        "file": session.file_display(module),
        "line": line,
    });
    if count != 1 {
        report["replacements"] = json!(count);
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap()
    }

    fn files_in(tag: &str, names: &[&str]) -> (PathBuf, Vec<PathBuf>) {
        let dir = std::env::temp_dir().join(format!("vbacli-unit-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let paths: Vec<PathBuf> = names.iter().map(|name| dir.join(name)).collect();
        for path in &paths {
            std::fs::write(path, "old").unwrap();
        }
        (dir, paths)
    }

    fn left_in(dir: &Path) -> Vec<String> {
        let mut left: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        left.sort();
        left
    }

    /// cvr1 0249 finding 2: an editor saves the last module while the edit stages and
    /// replaces the others. The save stays, and the files already replaced go back.
    #[test]
    fn a_save_while_the_edit_stages_is_kept_and_the_edit_is_undone() {
        let (dir, paths) = files_in("save-staging", &["A.bas", "B.bas"]);
        let read_sha = sha256_hex(b"old");
        let files: Vec<(PathBuf, String, &[u8])> = paths
            .iter()
            .zip([b"new A", b"new B"])
            .map(|(path, new)| (path.clone(), read_sha.clone(), new.as_slice()))
            .collect();
        let mut calls = 0;
        let error = write_files(&files, &mut |path| {
            calls += 1;
            if calls == 2 {
                std::fs::write(path, "editor B").unwrap();
            }
            Ok(())
        })
        .unwrap_err();
        assert_eq!(error.code, code::HASH_MISMATCH, "{}", error.message);
        assert!(
            error.message.contains("no file was changed"),
            "{}",
            error.message
        );
        assert_eq!(
            paths.iter().map(|p| read(p)).collect::<Vec<_>>(),
            ["old", "editor B"]
        );
        assert_eq!(left_in(&dir), ["A.bas", "B.bas"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// cvr1 09:09 finding 4: an Include that is a link is retargeted (an external checkout)
    /// while the edit stages. The two files hold the same bytes, so the hash check cannot tell;
    /// the file the link named is not replaced, and the write is a path change.
    #[cfg(unix)]
    #[test]
    fn retargeting_a_link_while_the_edit_stages_writes_nothing() {
        let (dir, paths) = files_in("link-retarget", &["A.bas", "B.bas"]);
        let link = dir.join("Shared.bas");
        std::os::unix::fs::symlink(&paths[0], &link).unwrap();
        let files = [(link.clone(), sha256_hex(b"old"), b"new".as_slice())];
        let error = write_files(&files, &mut |_| {
            std::fs::remove_file(&link)?;
            std::os::unix::fs::symlink(&paths[1], &link)
        })
        .unwrap_err();
        assert_eq!(error.code, code::PATH_CHANGED, "{}", error.message);
        assert!(
            error.message.contains("no file was changed"),
            "{}",
            error.message
        );
        assert_eq!(
            paths.iter().map(|p| read(p)).collect::<Vec<_>>(),
            ["old", "old"]
        );
        assert_eq!(left_in(&dir), ["A.bas", "B.bas", "Shared.bas"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// cvr1 09:09 finding 4: the link of a file the edit already replaced is retargeted
    /// before the edit finishes. Success would name a file that does not hold the edit: the
    /// replaced files are put back and the write is a path change.
    #[cfg(unix)]
    #[test]
    fn a_link_retargeted_after_its_file_was_replaced_puts_the_edit_back() {
        let (dir, paths) = files_in("link-moved", &["A.bas", "B.bas", "C.bas"]);
        let link = dir.join("Shared.bas");
        std::os::unix::fs::symlink(&paths[0], &link).unwrap();
        let read_sha = sha256_hex(b"old");
        let files = [
            (link.clone(), read_sha.clone(), b"new A".as_slice()),
            (paths[2].clone(), read_sha, b"new C".as_slice()),
        ];
        let mut calls = 0;
        let error = write_files(&files, &mut |_| {
            calls += 1;
            if calls == 2 {
                std::fs::remove_file(&link)?;
                std::os::unix::fs::symlink(&paths[1], &link)?;
            }
            Ok(())
        })
        .unwrap_err();
        assert_eq!(error.code, code::PATH_CHANGED, "{}", error.message);
        assert_eq!(
            paths.iter().map(|p| read(p)).collect::<Vec<_>>(),
            ["old", "old", "old"]
        );
        assert_eq!(left_in(&dir), ["A.bas", "B.bas", "C.bas", "Shared.bas"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// cvr1 12:19 finding 4: Root includes A.bas, Lib includes a link to it, and the edit
    /// writes A.bas through Root's path. A checkout retargets Lib's link to B.bas while the
    /// edit stages: Lib no longer reads the file the edit writes, so the write is a path change
    /// and nothing is written, though the path written through still names A.bas.
    #[cfg(unix)]
    #[test]
    fn retargeting_an_alias_the_write_does_not_use_writes_nothing() {
        let (dir, paths) = files_in("alias-retarget", &["A.bas", "B.bas"]);
        let link = dir.join("Lib.bas");
        std::os::unix::fs::symlink(&paths[0], &link).unwrap();
        let files = [FileWrite {
            path: paths[0].clone(),
            aliases: vec![link.clone()],
            target: write_destination(&paths[0]),
            read: sha256_hex(b"old"),
            bytes: b"new",
        }];
        let error = write_files_to(&files, &mut |_| {
            std::fs::remove_file(&link)?;
            std::os::unix::fs::symlink(&paths[1], &link)
        })
        .unwrap_err();
        assert_eq!(error.code, code::PATH_CHANGED, "{}", error.message);
        assert!(
            error.message.contains("Lib.bas") && error.message.contains("no file was changed"),
            "{}",
            error.message
        );
        assert_eq!(
            paths.iter().map(|p| read(p)).collect::<Vec<_>>(),
            ["old", "old"]
        );
        assert_eq!(left_in(&dir), ["A.bas", "B.bas", "Lib.bas"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// cvr1 12:19 finding 4: the alias moves after the file it named was replaced, while a
    /// second file is replaced: the edit is put back and the write is a path change.
    #[cfg(unix)]
    #[test]
    fn an_alias_retargeted_after_its_file_was_replaced_puts_the_edit_back() {
        let (dir, paths) = files_in("alias-moved", &["A.bas", "B.bas", "C.bas"]);
        let link = dir.join("Lib.bas");
        std::os::unix::fs::symlink(&paths[0], &link).unwrap();
        let read_sha = sha256_hex(b"old");
        let files = [
            FileWrite {
                path: paths[0].clone(),
                aliases: vec![link.clone()],
                target: write_destination(&paths[0]),
                read: read_sha.clone(),
                bytes: b"new A",
            },
            FileWrite {
                path: paths[2].clone(),
                aliases: Vec::new(),
                target: write_destination(&paths[2]),
                read: read_sha,
                bytes: b"new C",
            },
        ];
        let mut calls = 0;
        let error = write_files_to(&files, &mut |_| {
            calls += 1;
            if calls == 2 {
                std::fs::remove_file(&link)?;
                std::os::unix::fs::symlink(&paths[1], &link)?;
            }
            Ok(())
        })
        .unwrap_err();
        assert_eq!(error.code, code::PATH_CHANGED, "{}", error.message);
        assert_eq!(
            paths.iter().map(|p| read(p)).collect::<Vec<_>>(),
            ["old", "old", "old"]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// cvr1 0249 finding 2: putting a file back after a later file fails never replaces a
    /// save made to it after this edit wrote it; the file is named as not put back.
    #[test]
    fn putting_a_file_back_keeps_a_save_made_after_the_edit_wrote_it() {
        let (dir, paths) = files_in("save-rollback", &["A.bas", "B.bas", "C.bas"]);
        let read_sha = sha256_hex(b"old");
        let files: Vec<(PathBuf, String, &[u8])> = paths
            .iter()
            .zip([b"new A", b"new B", b"new C"])
            .map(|(path, new)| (path.clone(), read_sha.clone(), new.as_slice()))
            .collect();
        let a = paths[0].clone();
        let mut calls = 0;
        let error = write_files(&files, &mut |_| {
            calls += 1;
            if calls == 3 {
                std::fs::write(&a, "editor A").unwrap();
                return Err(std::io::Error::other("refused"));
            }
            Ok(())
        })
        .unwrap_err();
        assert_eq!(
            paths.iter().map(|p| read(p)).collect::<Vec<_>>(),
            ["editor A", "old", "old"]
        );
        assert_eq!(error.code, code::IO_ERROR);
        let details = error.details.unwrap();
        let kept = details["not_restored"].as_array().unwrap();
        assert_eq!(kept.len(), 1, "{kept:?}");
        assert_eq!(kept[0]["file"], display_path(&a));
        assert!(
            kept[0]["error"]
                .as_str()
                .unwrap()
                .contains("changed since this edit wrote it"),
            "{kept:?}"
        );
        assert_eq!(left_in(&dir), ["A.bas", "B.bas", "C.bas"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The conditional replace on Linux: a save that lands after the last check and before
    /// the exchange is exchanged back, and the staged file is removed.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_exchange_that_finds_a_save_gives_the_file_back() {
        let (dir, paths) = files_in("exchange", &["A.bas", "B.bas"]);
        let expected = sha256_hex(b"old");
        let staged = stage(&paths[0], b"new A").unwrap();
        assert!(matches!(
            swap_in(&staged, &paths[0], &expected, &mut |_| {}),
            Some(Ok(()))
        ));
        assert_eq!(read(&paths[0]), "new A");
        std::fs::write(&paths[1], "editor B").unwrap();
        let staged = stage(&paths[1], b"new B").unwrap();
        match swap_in(&staged, &paths[1], &expected, &mut |_| {}) {
            Some(Err(NotReplaced::Changed(actual))) => {
                assert_eq!(actual, sha256_hex(b"editor B"))
            }
            Some(Ok(())) => panic!("replaced a save"),
            Some(Err(NotReplaced::Io(e))) => panic!("{e}"),
            Some(Err(NotReplaced::Kept { kept, .. })) => panic!("kept {}", kept.display()),
            Some(Err(NotReplaced::Moved { now, .. })) => panic!("moved to {}", now.display()),
            None => panic!("this filesystem cannot exchange: {}", dir.display()),
        }
        assert_eq!(read(&paths[1]), "editor B");
        assert_eq!(left_in(&dir), ["A.bas", "B.bas"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// cvr1 06:00 finding 3: a first save lands after the last check (the exchange finds
    /// it) and a second save lands while the first is given back, at either moment. Neither
    /// save is deleted: the file keeps one, the other is kept beside it and named, and the
    /// result does not say the file is as it was.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_second_save_during_the_give_back_is_kept_and_named() {
        for at in [SwapMoment::Exchanged, SwapMoment::GivingBack] {
            let (dir, paths) = files_in(&format!("double-save-{at:?}"), &["A.bas"]);
            let path = &paths[0];
            let expected = sha256_hex(b"old");
            let staged = stage(path, b"new A").unwrap();
            std::fs::write(path, "editor 1").unwrap();
            let result = swap_in(&staged, path, &expected, &mut |now| {
                if now == at {
                    // An editor's save by rename, as most editors save.
                    let next = dir.join("editor.tmp");
                    std::fs::write(&next, "editor 2").unwrap();
                    std::fs::rename(&next, path).unwrap();
                }
            });
            let mut saves: Vec<String> = left_in(&dir)
                .iter()
                .map(|name| read(&dir.join(name)))
                .collect();
            saves.sort();
            assert_eq!(saves, ["editor 1", "editor 2"], "{at:?}");
            match result {
                Some(Err(NotReplaced::Kept { actual, kept })) => {
                    assert_eq!(actual, sha256_hex(read(path).as_bytes()), "{at:?}");
                    assert_ne!(read(path), read(&kept), "{at:?}");
                    assert_eq!(kept.parent(), Some(dir.as_path()), "{at:?}");
                    // What vbacli and `module.save` report: the kept save, and no claim
                    // that the file is as it was.
                    let error = saved_twice(path, &expected, &actual, &kept, &[]);
                    assert_eq!(error.code, code::HASH_MISMATCH);
                    assert!(
                        !error.message.contains("no file was changed"),
                        "{}",
                        error.message
                    );
                    assert!(
                        error.message.contains(&display_path(&kept)),
                        "{}",
                        error.message
                    );
                    let details = error.details.unwrap();
                    assert_eq!(details["recovery"], json!([display_path(&kept)]));
                }
                Some(Err(NotReplaced::Changed(_))) => panic!("{at:?}: says nothing changed"),
                Some(Err(NotReplaced::Io(e))) => panic!("{at:?}: {e}"),
                Some(Err(NotReplaced::Moved { now, .. })) => {
                    panic!("{at:?}: moved to {}", now.display())
                }
                Some(Ok(())) => panic!("{at:?}: replaced a save"),
                None => panic!("this filesystem cannot exchange: {}", dir.display()),
            }
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn a_failed_rename_puts_back_the_files_replaced_and_names_any_it_cannot() {
        let dir = std::env::temp_dir().join(format!("vbacli-unit-{}-restore", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let paths = ["A.bas", "B.bas", "C.bas"].map(|name| dir.join(name));
        for path in &paths {
            std::fs::write(path, "old").unwrap();
        }
        let read_sha = sha256_hex(b"old");
        let files: Vec<(PathBuf, String, &[u8])> = paths
            .iter()
            .zip([b"new A", b"new B", b"new C"])
            .map(|(path, new)| (path.clone(), read_sha.clone(), new.as_slice()))
            .collect();
        // A and B are replaced and C's rename fails; A goes back, B cannot.
        let mut calls = 0;
        let error = write_files(&files, &mut |_| {
            calls += 1;
            match calls {
                3 | 5 => Err(std::io::Error::other("refused")),
                _ => Ok(()),
            }
        })
        .unwrap_err();
        assert_eq!(
            [&paths[0], &paths[1], &paths[2]].map(|p| read(p)),
            ["old", "new B", "old"]
        );
        assert_eq!(error.code, code::IO_ERROR);
        assert!(
            error.message.contains(&format!(
                "{} already had the edit and could not be put back",
                display_path(&paths[1])
            )),
            "{}",
            error.message
        );
        assert!(!error.message.contains("no file was changed"));
        let details = error.details.unwrap();
        assert_eq!(details["not_restored"].as_array().unwrap().len(), 1);
        // A first rename that fails changes nothing and says so.
        std::fs::write(&paths[1], "old").unwrap();
        let error =
            write_files(&files, &mut |_| Err(std::io::Error::other("refused"))).unwrap_err();
        assert!(
            error.message.ends_with("no file was changed"),
            "{}",
            error.message
        );
        assert_eq!(paths.each_ref().map(|p| read(p)), ["old", "old", "old"]);
        let mut left: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        left.sort();
        assert_eq!(left, ["A.bas", "B.bas", "C.bas"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
