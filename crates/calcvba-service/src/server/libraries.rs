//! The object browser's requests: what libraries and projects declare, and names found in both.

use std::hash::{Hash, Hasher};

use calcvba_com::library_names::{
    Accessor, LibraryMember, LibraryMemberKind, LibraryType, LibraryTypeKind,
};
use calcvba_language_service::libraries::{
    Library, LibraryReference, LibraryState, braced, library_references,
};
use calcvba_language_service::{ModuleId, NameKind, ProjectId, Symbol};
use serde_json::{Value, json};

use super::{Failure, Outcome, Server, fail, module_kind_name, str_arg};
use crate::protocol::codes;

const PAGE: usize = 500;
const LARGEST_PAGE: usize = 2_000;
const SEARCH_PAGE: usize = 200;

impl Server {
    pub(super) fn library_types(&self, args: &Value) -> Outcome {
        let project = self.project_arg(args)?;
        let references = library_references(&self.ws.compiler_manifest(project));
        let reference = library_arg(&references, args)?;
        let page = Page::of(args, PAGE, version_of(&references))?;
        let Some(library) = self.library(reference)? else {
            return Ok(pending_json(reference));
        };
        let hidden = flag(args, "include_hidden")?;
        let types: Vec<&LibraryType> = library
            .names
            .types
            .iter()
            .filter(|ty| hidden || !ty.hidden)
            .collect();
        let mut out = json!({"library": library_json(reference, &library)});
        page.cut(&mut out, "types", types.len(), |at| type_json(types[at]));
        Ok(out)
    }

    pub(super) fn library_members(&self, args: &Value) -> Outcome {
        let project = self.project_arg(args)?;
        let references = library_references(&self.ws.compiler_manifest(project));
        let reference = library_arg(&references, args)?;
        let page = Page::of(args, PAGE, version_of(&references))?;
        let name = str_arg(args, "type")?;
        let Some(library) = self.library(reference)? else {
            return Ok(pending_json(reference));
        };
        let ty = library
            .names
            .types
            .iter()
            .find(|ty| ty.name.eq_ignore_ascii_case(name))
            .ok_or_else(|| {
                fail(
                    codes::SYMBOL_NOT_FOUND,
                    format!("`{}` has no type `{name}`", reference.name),
                )
            })?;
        let hidden = flag(args, "include_hidden")?;
        let members: Vec<&LibraryMember> = ty
            .members
            .iter()
            .filter(|member| hidden || !member.hidden)
            .collect();
        let mut out = json!({
            "library": library_json(reference, &library),
            "type": ty.name,
            "kind": type_kind(ty.kind),
        });
        page.cut(&mut out, "members", members.len(), |at| {
            member_json(members[at])
        });
        Ok(out)
    }

    pub(super) fn project_members(&self, args: &Value) -> Outcome {
        let project = self.project_arg(args)?;
        let references = library_references(&self.ws.compiler_manifest(project));
        let page = Page::of(args, PAGE, version_of(&references))?;
        let mut modules = Vec::new();
        let (mut before, end) = (0, page.start + page.limit);
        let mut more = false;
        for module in self.ws.modules(project) {
            let symbols = self.members_of(module);
            let (first, last) = (before, before + symbols.len());
            before = last;
            // A module without members is in the page that ends where it would start.
            if last < page.start || (last == page.start && page.start > 0) {
                continue;
            }
            if first > end || (first == end && !symbols.is_empty()) {
                more = true;
                break;
            }
            let shown =
                &symbols[page.start.saturating_sub(first)..(end - first).min(symbols.len())];
            let mut out = json!({
                "name": self.ws.module_name(module),
                "kind": self.ws.module_kind(module).map(module_kind_name),
                "symbols": shown.iter().map(|s| self.symbol_json(s)).collect::<Vec<_>>(),
            });
            if first >= page.start {
                out["declaration_errors"] =
                    json!(self.diagnostics_json(&self.ws.declaration_errors(module)));
            }
            modules.push(out);
            more = last > end;
            if more {
                break;
            }
        }
        let mut out = json!({"modules": modules});
        if more {
            out["next_cursor"] = json!(page.cursor(end, &[]));
        }
        Ok(out)
    }

    pub(super) fn symbol_search(&self, args: &Value) -> Outcome {
        let project = self.project_arg(args)?;
        let text = str_arg(args, "text")?.to_lowercase();
        if text.chars().count() < 2 {
            return Err(fail(
                codes::INVALID_ARGS,
                "`text` has at least two characters",
            ));
        }
        let (in_project, in_libraries) = match args.get("scope").and_then(Value::as_str) {
            None | Some("all") => (true, true),
            Some("project") => (true, false),
            Some("libraries") => (false, true),
            Some(other) => {
                return Err(fail(
                    codes::INVALID_ARGS,
                    format!("`scope` is `project`, `libraries` or `all`, not `{other}`"),
                ));
            }
        };
        let references = library_references(&self.ws.compiler_manifest(project));
        let page = Page::of(args, SEARCH_PAGE, version_of(&references))?;
        let only = match args.get("library") {
            None | Some(Value::Null) => None,
            Some(_) => Some(library_arg(&references, args)?),
        };
        let whole_word = flag(args, "whole_word")?;
        let hidden = flag(args, "include_hidden")?;
        let matches = |name: &str| {
            let name = name.to_lowercase();
            if whole_word {
                name == text
            } else {
                name.contains(&text)
            }
        };

        let mut found = Vec::new();
        if in_project && only.is_none() {
            for searched in self.ws.project_closure(project) {
                self.search_project(searched, &matches, &mut found);
            }
        }
        let (mut ready, mut pending, mut unavailable) = (Vec::new(), Vec::new(), Vec::new());
        for (at, reference) in references.iter().enumerate() {
            if !in_libraries || only.is_some_and(|only| !std::ptr::eq(only, reference)) {
                continue;
            }
            let library = match self.libraries.get(reference) {
                LibraryState::Ready(library) => library,
                LibraryState::Pending => {
                    pending.push(reference.name.clone());
                    continue;
                }
                LibraryState::Unavailable(message) => {
                    unavailable.push(json!({"library": reference.name, "message": message}));
                    continue;
                }
            };
            // The next pages have the libraries of the first, or their places would shift.
            if page
                .libraries
                .as_ref()
                .is_some_and(|first| !first.contains(&at))
            {
                continue;
            }
            ready.push(at);
            for ty in library.names.types.iter().filter(|ty| hidden || !ty.hidden) {
                if matches(&ty.name) {
                    found.push(json!({
                        "library": reference.name,
                        "name": ty.name,
                        "kind": type_kind(ty.kind),
                    }));
                }
                for member in ty.members.iter().filter(|m| hidden || !m.hidden) {
                    if matches(&member.name) {
                        found.push(json!({
                            "library": reference.name,
                            "type": ty.name,
                            "name": member.name,
                            "kind": member_kind(member.kind),
                        }));
                    }
                }
            }
        }
        let end = (page.start + page.limit).min(found.len());
        let mut out = json!({"pending": pending, "unavailable": unavailable});
        if end < found.len() {
            out["next_cursor"] = json!(page.cursor(end, &ready));
        }
        out["matches"] = found.drain(page.start.min(end)..end).collect();
        Ok(out)
    }

    fn search_project(
        &self,
        project: ProjectId,
        matches: &impl Fn(&str) -> bool,
        found: &mut Vec<Value>,
    ) {
        let project_name = self.ws.project_name(project);
        for module in self.ws.modules(project) {
            let own = self.ws.module_symbol(module);
            for symbol in own.into_iter().chain(self.members_of(module)) {
                if matches(&symbol.name) {
                    found.push(json!({
                        "project": project_name,
                        "project_id": project.to_string(),
                        "container": symbol.container,
                        "name": symbol.name,
                        "kind": symbol.kind.as_str(),
                        "symbol_id": symbol.id,
                    }));
                }
            }
        }
    }

    /// What `module` declares, without what its procedures do.
    fn members_of(&self, module: ModuleId) -> Vec<Symbol> {
        let mut symbols = self.ws.declared_symbols(module);
        // `Project.Module`: a constant with a longer path is a procedure's.
        symbols.retain(|symbol| match symbol.kind {
            NameKind::Variable | NameKind::Parameter | NameKind::Label => false,
            NameKind::Const => symbol
                .container
                .as_deref()
                .is_none_or(|container| container.matches('.').count() <= 1),
            _ => true,
        });
        symbols
    }

    /// The library `reference` names, or none while it is read.
    fn library(
        &self,
        reference: &LibraryReference,
    ) -> Result<Option<std::sync::Arc<Library>>, Failure> {
        match self.libraries.get(reference) {
            LibraryState::Ready(library) => Ok(Some(library)),
            LibraryState::Pending => Ok(None),
            LibraryState::Unavailable(message) => Err(fail(
                codes::LIBRARY_UNAVAILABLE,
                format!("`{}` cannot be read: {message}", reference.name),
            )),
        }
    }
}

/// The reference `library` names, with `guid` and `version` where two have the name.
fn library_arg<'r>(
    references: &'r [LibraryReference],
    args: &Value,
) -> Result<&'r LibraryReference, Failure> {
    let name = str_arg(args, "library")?;
    let guid = match args.get("guid") {
        None | Some(Value::Null) => None,
        Some(_) => Some(braced(str_arg(args, "guid")?)),
    };
    let version = match args.get("version") {
        None | Some(Value::Null) => None,
        Some(_) => {
            let text = str_arg(args, "version")?;
            let parsed = text
                .split_once('.')
                .and_then(|(major, minor)| Some((major.parse().ok()?, minor.parse().ok()?)));
            Some(parsed.ok_or_else(|| {
                fail(
                    codes::INVALID_ARGS,
                    format!("`version` is written as `1.0`, not `{text}`"),
                )
            })?)
        }
    };
    let found: Vec<&LibraryReference> = references
        .iter()
        .filter(|reference| reference.name.eq_ignore_ascii_case(name))
        .filter(|reference| guid.is_none() || reference.guid() == guid)
        .filter(|reference| version.is_none_or(|(major, minor)| reference.is_version(major, minor)))
        .collect();
    match found[..] {
        [only] => Ok(only),
        [] => Err(fail(
            codes::LIBRARY_NOT_FOUND,
            format!("the project does not reference a library `{name}` with that identity"),
        )),
        _ => Err(fail(
            codes::INVALID_ARGS,
            format!(
                "the project references more than one library `{name}`: give its `guid` and `version`"
            ),
        )),
    }
}

/// Changes with the references: a cursor is of no use after that.
fn version_of(references: &[LibraryReference]) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    format!("{references:?}").hash(&mut hasher);
    hasher.finish()
}

/// The part of a list a request asks for.
struct Page {
    start: usize,
    limit: usize,
    references: u64,
    /// The libraries of the search's first page, as places in the references.
    libraries: Option<Vec<usize>>,
}

impl Page {
    fn of(args: &Value, default: usize, references: u64) -> Result<Self, Failure> {
        let limit = match args.get("limit") {
            None | Some(Value::Null) => default,
            Some(limit) => limit
                .as_u64()
                .filter(|limit| (1..=LARGEST_PAGE as u64).contains(limit))
                .ok_or_else(|| {
                    fail(
                        codes::INVALID_ARGS,
                        format!("`limit` is a number from 1 to {LARGEST_PAGE}"),
                    )
                })? as usize,
        };
        let mut page = Self {
            start: 0,
            limit,
            references,
            libraries: None,
        };
        if let Some(cursor) = args.get("cursor").filter(|cursor| !cursor.is_null()) {
            let parsed = cursor.as_str().and_then(|text| {
                let mut parts = text.split('-');
                let version = u64::from_str_radix(parts.next()?, 16).ok()?;
                let start = parts.next()?.parse().ok()?;
                let libraries: Option<Vec<usize>> = parts.map(|part| part.parse().ok()).collect();
                (version == references).then_some((start, libraries?))
            });
            let (start, libraries) = parsed.ok_or_else(|| {
                fail(
                    codes::INVALID_ARGS,
                    "the `cursor` is not one of this list, or the references changed: start again",
                )
            })?;
            page.start = start;
            page.libraries = Some(libraries);
        }
        Ok(page)
    }

    fn cursor(&self, start: usize, libraries: &[usize]) -> String {
        let mut text = format!("{:x}-{start}", self.references);
        for library in libraries {
            text.push_str(&format!("-{library}"));
        }
        text
    }

    /// Puts this page of `count` items in `out`, and `next_cursor` if there are more.
    fn cut(&self, out: &mut Value, name: &str, count: usize, item: impl Fn(usize) -> Value) {
        let end = self.start.saturating_add(self.limit).min(count);
        out[name] = (self.start.min(end)..end).map(item).collect();
        if end < count {
            out["next_cursor"] = json!(self.cursor(end, &[]));
        }
    }
}

fn flag(args: &Value, name: &str) -> Result<bool, Failure> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(false),
        Some(value) => value
            .as_bool()
            .ok_or_else(|| fail(codes::INVALID_ARGS, format!("`{name}` is true or false"))),
    }
}

fn pending_json(reference: &LibraryReference) -> Value {
    let mut library = json!({"name": reference.name});
    if let Some(guid) = reference.guid() {
        library["guid"] = json!(guid);
    }
    json!({"library": library, "pending": true})
}

fn library_json(reference: &LibraryReference, library: &Library) -> Value {
    let names = &library.names;
    let mut out = json!({"name": reference.name, "description": names.description});
    if !names.guid.is_empty() {
        out["guid"] = json!(braced(&names.guid));
        out["version"] = json!(format!("{}.{}", names.major_version, names.minor_version));
    }
    if let Some(path) = &library.path {
        out["path"] = json!(path);
    }
    if !library.platforms.is_empty() {
        out["platforms"] = json!(library.platforms);
    }
    out
}

fn type_json(ty: &LibraryType) -> Value {
    let mut out = json!({"name": ty.name, "kind": type_kind(ty.kind)});
    if ty.creatable {
        out["creatable"] = json!(true);
    }
    finish_json(&mut out, ty.hidden, ty.help.as_deref());
    out
}

fn member_json(member: &LibraryMember) -> Value {
    let mut out = json!({
        "name": member.name,
        "kind": member_kind(member.kind),
        "signature": member.signature,
    });
    if !member.accessors.is_empty() {
        out["accessors"] = member
            .accessors
            .iter()
            .map(|accessor| match accessor {
                Accessor::Get => "get",
                Accessor::Let => "let",
                Accessor::Set => "set",
            })
            .collect();
    }
    if let Some(type_name) = &member.type_name {
        out["type"] = json!(type_name);
    }
    if let Some((value, type_name)) = &member.value {
        out["value"] = json!(value);
        out["type"] = json!(type_name);
    }
    if member.is_default {
        out["default"] = json!(true);
    }
    finish_json(&mut out, member.hidden, member.help.as_deref());
    out
}

fn finish_json(out: &mut Value, hidden: bool, help: Option<&str>) {
    if hidden {
        out["hidden"] = json!(true);
    }
    if let Some(help) = help {
        out["help"] = json!(help);
    }
}

fn type_kind(kind: LibraryTypeKind) -> &'static str {
    match kind {
        LibraryTypeKind::Class => "class",
        LibraryTypeKind::Interface => "interface",
        LibraryTypeKind::Module => "module",
        LibraryTypeKind::Enum => "enum",
        LibraryTypeKind::Record => "type",
        LibraryTypeKind::Alias => "alias",
    }
}

fn member_kind(kind: LibraryMemberKind) -> &'static str {
    match kind {
        LibraryMemberKind::Sub => "sub",
        LibraryMemberKind::Function => "function",
        LibraryMemberKind::Property => "property",
        LibraryMemberKind::Event => "event",
        LibraryMemberKind::Const => "const",
        LibraryMemberKind::EnumMember => "enum_member",
        LibraryMemberKind::Field => "field",
    }
}
