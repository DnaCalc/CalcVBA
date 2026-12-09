//! Edits: SHA-256-checked text transactions over module files (rename is in
//! `rename.rs`).
//! Every edit is made in memory first and checked by the compiler; with
//! `apply` the files are written together under this user's write lock:
//! each is read again and must still hold the text the edit was made from,
//! then each goes through a temporary file of its own renamed over it, and
//! a failed rename puts back the files already replaced. Otherwise nothing
//! is written (a dry run).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use calcvba_language_service::pretty::changed_ranges;
use calcvba_language_service::{DiagnosticSeverity, LineIndex, ModuleId, ModuleKind, Position};
use serde_json::{Map, Value, json};

use super::Args;
use super::diag;
use crate::envelope::{CommandError, code};
use crate::session::{Session, display_path};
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
/// when `apply`; otherwise put the old texts back.
pub(super) fn commit(
    session: &mut Session,
    new_texts: BTreeMap<ModuleId, String>,
    apply: bool,
    include_diagnostics: bool,
    max_diagnostics: usize,
) -> Result<Value, CommandError> {
    let errors = |session: &Session| {
        diag::collect(session)
            .iter()
            .filter(|d| d.severity == DiagnosticSeverity::Error)
            .count()
    };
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
    let written = match (apply, &office) {
        (false, _) => Ok(None),
        (true, Some(office)) => write_office(session, office).map(Some),
        (true, None) => write_all(session, &new_texts, &originals).map(|()| None),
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
            t.lines()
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
        let mut code = text
            .lines()
            .filter(|l| !is_attribute(l))
            .collect::<Vec<_>>()
            .join("\r\n");
        if text.ends_with('\n') {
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
    write_files(&[(path.to_path_buf(), read, &bytes)], &mut |from, to| {
        std::fs::rename(from, to)
    })?;
    Ok(sha256_hex(&bytes))
}

/// Write every module file.
fn write_all(
    session: &Session,
    texts: &BTreeMap<ModuleId, String>,
    originals: &BTreeMap<ModuleId, String>,
) -> Result<(), CommandError> {
    let files: Vec<(PathBuf, String, &[u8])> = texts
        .iter()
        .filter_map(|(module, text)| {
            let file = session.file(*module)?;
            let read = sha256_hex(originals[module].as_bytes());
            Some((file.path.clone(), read, text.as_bytes()))
        })
        .collect();
    write_files(&files, &mut |from, to| std::fs::rename(from, to))
}

/// A new file's bytes written beside the file they replace.
struct Staged {
    path: PathBuf,
    temp: PathBuf,
    /// The file's bytes before the edit, to put back if a later file fails.
    original: Vec<u8>,
}

/// Replace each `(path, sha256 of the bytes the edit was made from, new
/// bytes)`. Under this user's write lock, every file is read again and must
/// still hold the bytes the edit was made from (a save since then is never
/// overwritten); the new bytes are staged in temporary files of this
/// process's own and then renamed over the files. If a rename fails, the
/// files already replaced are put back and any that cannot be are named.
fn write_files(
    files: &[(PathBuf, String, &[u8])],
    rename: &mut dyn FnMut(&Path, &Path) -> std::io::Result<()>,
) -> Result<(), CommandError> {
    let _lock = WriteLock::acquire()?;
    let mut originals = Vec::new();
    for (path, read, _) in files {
        let current = std::fs::read(path).map_err(|e| {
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
            return Err(CommandError::new(
                code::HASH_MISMATCH,
                format!(
                    "{} changed on disk since it was read (sha256 {actual}, read {read}); no file was changed; read it again",
                    display_path(path)
                ),
            )
            .with_details(json!({
                "file": display_path(path),
                "expected": read,
                "actual": actual,
            })));
        }
        originals.push(current);
    }
    let mut staged: Vec<Staged> = Vec::new();
    for ((path, _, bytes), original) in files.iter().zip(originals) {
        match stage(path, bytes) {
            Ok(temp) => staged.push(Staged {
                path: path.clone(),
                temp,
                original,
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
        let Err(error) = rename(&file.temp, &file.path) else {
            continue;
        };
        for rest in &staged[at..] {
            let _ = std::fs::remove_file(&rest.temp);
        }
        let mut kept = Vec::new();
        for done in &staged[..at] {
            let restored = stage(&done.path, &done.original).and_then(|temp| {
                rename(&temp, &done.path).inspect_err(|_| {
                    let _ = std::fs::remove_file(&temp);
                })
            });
            if let Err(e) = restored {
                kept.push(json!({"file": display_path(&done.path), "error": e.to_string()}));
            }
        }
        let message = format!("cannot write {}: {error}", display_path(&file.path));
        if kept.is_empty() {
            return Err(CommandError::new(
                code::IO_ERROR,
                format!("{message}; no file was changed"),
            ));
        }
        let names: Vec<&str> = kept.iter().filter_map(|k| k["file"].as_str()).collect();
        return Err(CommandError::new(
            code::IO_ERROR,
            format!(
                "{message}; {} already had the edit and could not be put back",
                names.join(", ")
            ),
        )
        .with_details(json!({"not_restored": kept})));
    }
    Ok(())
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
/// MCP server or calcvba-service) never interleave.
struct WriteLock {
    _file: std::fs::File,
}

impl WriteLock {
    fn acquire() -> Result<Self, CommandError> {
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

/// `text` with LF line breaks turned into the file's CRLF ones.
fn adapt(text: &str, crlf: bool) -> String {
    if crlf {
        text.replace("\r\n", "\n").replace('\n', "\r\n")
    } else {
        text.to_string()
    }
}

/// The byte ranges of a text's lines, without their line breaks.
fn line_bounds(text: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = 0;
    for (at, _) in text.match_indices('\n') {
        let end = if at > start && text.as_bytes()[at - 1] == b'\r' {
            at - 1
        } else {
            at
        };
        out.push((start, end));
        start = at + 1;
    }
    if start < text.len() {
        out.push((start, text.len()));
    }
    out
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
    let mut outcome = commit(session, texts, apply, include, max)?;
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
    for (module, ranges) in changed {
        next = next.with_pretty_listing(module, &ranges).0;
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
    let file_lines: Vec<&str> = file_text.split_inclusive('\n').collect();
    let module_lines: Vec<&str> = module_text.split('\n').collect();
    let header = header_lines as usize;
    let body = file_lines.len().checked_sub(header)?;
    let trailing = module_lines.len() - body;
    if trailing > 1 || (trailing == 1 && !module_lines[body].is_empty()) {
        return None;
    }
    let mut out: String = file_lines[..header].concat();
    for (line, new_content) in file_lines[header..].iter().zip(&module_lines) {
        let content = line.trim_end_matches(['\r', '\n']);
        out.push_str(new_content.trim_end_matches('\r'));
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
            format!("{what} is not in the file; read it again (ctx.member_source, ctx.read_window) and copy it exactly"),
        )),
        n => Err(CommandError::new(
            code::TEXT_AMBIGUOUS,
            format!("{what} occurs {n} times; include more context or set replace_all"),
        )
        .with_details(json!({
            "lines": found.iter().map(|at| text[..*at].matches('\n').count() + 1).collect::<Vec<_>>()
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
    let crlf = file.text.contains("\r\n");
    let mut text = texts
        .get(&module)
        .cloned()
        .unwrap_or_else(|| file.text.clone());
    let eol = if crlf { "\r\n" } else { "\n" };
    let mut changed_at = 0usize;
    let mut count = 1usize;
    match kind {
        "replace_text" => {
            let old = adapt(op.need("old_text")?, crlf);
            let new = adapt(op.need("new_text")?, crlf);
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
            let anchor = adapt(op.need("anchor_text")?, crlf);
            let insert = adapt(op.need("insert_text")?, crlf);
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
                && text[start..end] != adapt(expected, crlf)
            {
                return Err(CommandError::new(
                    code::TEXT_NOT_FOUND,
                    format!("the span holds `{}`, not expected_text", &text[start..end]),
                ));
            }
            text.replace_range(start..end, &adapt(op.need("new_text")?, crlf));
            changed_at = start;
        }
        "set_content" => {
            text = adapt(op.need("new_content")?, crlf);
        }
        "replace_member" | "delete_member" => {
            let decl = decl
                .as_ref()
                .expect("member operations resolve a declaration");
            let old = member_text(session, decl)?;
            let at = find_unique(&text, &old, "the member's text")?;
            if kind == "replace_member" {
                let new = adapt(op.need("new_text")?.trim_end_matches(['\r', '\n']), crlf);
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
            let new = adapt(op.need("new_text")?.trim_end_matches(['\r', '\n']), crlf);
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
    let line = text[..changed_at.min(text.len())].matches('\n').count() + 1;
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
        let error = write_files(&files, &mut |from, to| {
            calls += 1;
            match calls {
                3 | 5 => Err(std::io::Error::other("refused")),
                _ => std::fs::rename(from, to),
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
            write_files(&files, &mut |_, _| Err(std::io::Error::other("refused"))).unwrap_err();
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
