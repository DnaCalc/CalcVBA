//! The text of an open document, with LSP's positions: a 0-based line and a
//! 0-based character in UTF-16 code units.

use serde_json::{Value, json};

/// A file (or an unsaved document) the editor has open.
pub(crate) struct Document {
    /// The URI as the editor wrote it: results name the document the same way.
    pub uri: String,
    pub version: i64,
    /// The editor's text.
    pub text: String,
    /// The text the service has.
    pub sent: String,
    /// The text to go back to when the editor closes the document without
    /// saving it: the last saved text, or another client's.
    pub revert: String,
    /// The snapshot this document's last edit made.
    pub snapshot: u64,
    /// The module, or why there is none.
    pub module: Option<ModuleName>,
    /// The project made for this one file, when no project file includes it.
    pub own_project: Option<ProjectName>,
}

/// An open project. Two can have one name (`VBAProject`): the service's
/// `project_id` tells them apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProjectName {
    pub name: String,
    /// `None` with a service older than the id.
    pub id: Option<String>,
}

impl ProjectName {
    /// The project whose name `value` has under `name`.
    pub fn of(value: &Value, name: &str) -> Option<ProjectName> {
        Some(ProjectName {
            name: value[name].as_str()?.to_string(),
            id: value["project_id"].as_str().map(str::to_string),
        })
    }

    /// What the project is looked up by.
    pub fn key(&self) -> String {
        self.id.clone().unwrap_or_else(|| self.name.to_lowercase())
    }

    /// What names the project in a request.
    pub fn args(&self) -> Value {
        json!({"project": self.name, "project_id": self.id})
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ModuleName {
    pub project: ProjectName,
    pub module: String,
}

impl ModuleName {
    /// The module `value` names: its project, and the module under `module`.
    pub fn of(value: &Value, module: &str) -> Option<ModuleName> {
        Some(ModuleName {
            project: ProjectName::of(value, "project")?,
            module: value[module].as_str()?.to_string(),
        })
    }

    /// `Project.Module`, as a symbol's container is written.
    pub fn qualified(&self) -> String {
        format!("{}.{}", self.project.name, self.module)
    }

    /// Names are case-insensitive: what the module is looked up by.
    pub fn key(&self) -> String {
        format!("{}.{}", self.project.key(), self.module.to_lowercase())
    }

    /// What names the module in a request.
    pub fn args(&self) -> Value {
        let mut args = self.project.args();
        args["module"] = json!(self.module);
        args
    }
}

/// The byte offset of an LSP position. Past the end of its line it is the end
/// of the line, as LSP says; past the last line, the end of the text.
pub(crate) fn offset_at(text: &str, position: &Value) -> usize {
    let line = position["line"].as_u64().unwrap_or(0);
    let character = position["character"].as_u64().unwrap_or(0);
    let mut start = 0;
    for _ in 0..line {
        match line_end(text, start) {
            (_, Some(next)) => start = next,
            (_, None) => return text.len(),
        }
    }
    let (end, _) = line_end(text, start);
    let mut units = 0;
    for (at, c) in text[start..end].char_indices() {
        if units >= character {
            return start + at;
        }
        units += c.len_utf16() as u64;
    }
    end
}

/// Where the line that starts at `start` ends, and where the next one starts.
fn line_end(text: &str, start: usize) -> (usize, Option<usize>) {
    match text[start..].find(['\r', '\n']) {
        None => (text.len(), None),
        Some(at) => {
            let end = start + at;
            let width = if text[end..].starts_with("\r\n") {
                2
            } else {
                1
            };
            (end, Some(end + width))
        }
    }
}

/// The LSP position of a byte offset.
pub(crate) fn position_of(text: &str, offset: usize) -> Value {
    let (mut line, mut start) = (0, 0);
    while let (_, Some(next)) = line_end(text, start) {
        if next > offset {
            break;
        }
        line += 1;
        start = next;
    }
    json!({"line": line, "character": utf16_len(&text[start..offset])})
}

pub(crate) fn utf16_len(text: &str) -> usize {
    text.chars().map(char::len_utf16).sum()
}

/// The length of each line in UTF-16 code units.
pub(crate) fn line_lengths(text: &str) -> Vec<u64> {
    let mut lengths = Vec::new();
    let mut start = 0;
    loop {
        let (end, next) = line_end(text, start);
        lengths.push(utf16_len(&text[start..end]) as u64);
        match next {
            Some(next) => start = next,
            None => return lengths,
        }
    }
}

/// `textDocument/didChange`'s changes, in their order.
pub(crate) fn apply_changes(text: &mut String, changes: &[Value]) {
    for change in changes {
        let new = change["text"].as_str().unwrap_or("");
        if change["range"].is_object() {
            let start = offset_at(text, &change["range"]["start"]);
            let end = offset_at(text, &change["range"]["end"]).max(start);
            text.replace_range(start..end, new);
        } else {
            *text = new.to_string();
        }
    }
}

/// The one LSP edit that makes `new` of `old`, leaving alone the text they
/// start and end with, so the caret and the marks elsewhere stay.
pub(crate) fn edit_between(old: &str, new: &str) -> Value {
    let mut start = old
        .bytes()
        .zip(new.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    while !old.is_char_boundary(start) || !new.is_char_boundary(start) || splits_break(old, start) {
        start -= 1;
    }
    let mut tail = old[start..]
        .bytes()
        .rev()
        .zip(new[start..].bytes().rev())
        .take_while(|(a, b)| a == b)
        .count();
    while !old.is_char_boundary(old.len() - tail)
        || !new.is_char_boundary(new.len() - tail)
        || splits_break(old, old.len() - tail)
    {
        tail -= 1;
    }
    json!({
        "range": {
            "start": position_of(old, start),
            "end": position_of(old, old.len() - tail),
        },
        "newText": &new[start..new.len() - tail],
    })
}

/// Between a `\r` and its `\n` there is no LSP position.
fn splits_break(text: &str, at: usize) -> bool {
    at > 0 && text[..at].ends_with('\r') && text[at..].starts_with('\n')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_count_utf16_units_and_stop_at_the_end_of_a_line() {
        let text = "a😀b\r\nc\rd\n";
        for (line, character, offset) in [
            (0, 1, 1),
            (0, 3, 5),
            (0, 99, 6),
            (1, 0, 8),
            (2, 1, 11),
            (3, 0, 12),
            (9, 0, 12),
        ] {
            let position = json!({"line": line, "character": character});
            assert_eq!(offset_at(text, &position), offset, "{position}");
        }
        assert_eq!(position_of(text, 5), json!({"line": 0, "character": 3}));
        assert_eq!(position_of(text, 12), json!({"line": 3, "character": 0}));
        assert_eq!(line_lengths(text), [4, 1, 1, 0]);
    }

    #[test]
    fn the_edit_between_two_texts_makes_the_second() {
        for (old, new) in [
            ("", "x"),
            ("a\r\nb\r\n", "a\r\nc\r\nb\r\n"),
            ("a\r\nb", "a\nb"),
            ("é", "è"),
            ("aaa", "aa"),
            ("same", "same"),
            ("x\ry", "x\r\ny"),
        ] {
            let mut text = old.to_string();
            let edit = edit_between(old, new);
            apply_changes(
                &mut text,
                &[json!({"range": edit["range"], "text": edit["newText"]})],
            );
            assert_eq!(text, new, "{old:?} -> {new:?}: {edit}");
        }
    }
}
