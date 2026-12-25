//! The service's kinds, ranges and classes as LSP's.

use serde_json::{Value, json};

/// A service range (1-based lines and columns) as an LSP range (0-based).
pub(crate) fn range(range: &Value) -> Value {
    let position = |p: &Value| {
        let less = |name: &str| p[name].as_u64().unwrap_or(1).saturating_sub(1);
        json!({"line": less("line"), "character": less("column")})
    };
    json!({"start": position(&range["start"]), "end": position(&range["end"])})
}

pub(crate) fn completion_kind(kind: &str) -> u32 {
    match kind {
        "sub" | "function" | "declare" | "library_function" => 3,
        "field" => 5,
        "class" | "library_object" => 7,
        "project" | "module" | "library" => 9,
        "property" | "property_get" | "property_let" | "property_set" => 10,
        "enum" => 13,
        "keyword" => 14,
        "enum_member" => 20,
        "const" | "library_const" => 21,
        "type" => 22,
        "event" => 23,
        _ => 6,
    }
}

pub(crate) fn symbol_kind(kind: &str) -> u32 {
    match kind {
        "project" | "module" | "library" => 2,
        "class" => 5,
        "property" | "property_get" | "property_let" | "property_set" => 7,
        "field" => 8,
        "enum" => 10,
        "sub" | "function" | "declare" => 12,
        "const" => 14,
        "enum_member" => 22,
        "type" => 23,
        "event" => 24,
        _ => 13,
    }
}

/// The token types semantic tokens are numbered by.
pub(crate) const TOKEN_TYPES: &[&str] = &[
    "namespace",
    "class",
    "enum",
    "struct",
    "parameter",
    "variable",
    "property",
    "enumMember",
    "event",
    "function",
    "macro",
    "keyword",
    "comment",
    "string",
    "number",
    "operator",
];

fn token_type(class: &str) -> Option<&'static str> {
    Some(match class {
        "project" | "module" | "library" => "namespace",
        "class" | "library_object" => "class",
        "enum" => "enum",
        "type" => "struct",
        "parameter" => "parameter",
        "variable" | "const" | "library_const" => "variable",
        "field" | "property" => "property",
        "enum_member" => "enumMember",
        "event" => "event",
        "sub" | "function" | "declare" | "library_function" => "function",
        "preprocessor" => "macro",
        "keyword" => "keyword",
        // Code that conditional compilation leaves out looks as a comment does.
        "comment" | "inactive" => "comment",
        "string" => "string",
        "number" | "date" => "number",
        "operator" => "operator",
        _ => return None,
    })
}

/// `syntax.classify`'s spans as LSP's numbers, five for each token: a token is
/// on one line, so a span over more lines is one token on each.
pub(crate) fn semantic_tokens(spans: &[Value], line_lengths: &[u64]) -> Vec<u64> {
    let mut data = Vec::with_capacity(spans.len() * 5);
    let (mut last_line, mut last_start) = (0, 0);
    for span in spans {
        let Some(kind) = span["class"].as_str().and_then(token_type) else {
            continue;
        };
        let Some(kind) = TOKEN_TYPES.iter().position(|t| *t == kind) else {
            continue;
        };
        let at = range(&span["range"]);
        let number = |end: &str, name: &str| at[end][name].as_u64().unwrap_or(0);
        let (first, last) = (number("start", "line"), number("end", "line"));
        for line in first..=last {
            let start = if line == first {
                number("start", "character")
            } else {
                0
            };
            let end = if line == last {
                number("end", "character")
            } else {
                line_lengths.get(line as usize).copied().unwrap_or(0)
            };
            if end <= start {
                continue;
            }
            let from = if line == last_line { last_start } else { 0 };
            data.extend([line - last_line, start - from, end - start, kind as u64, 0]);
            (last_line, last_start) = (line, start);
        }
    }
    data
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_over_two_lines_is_one_on_each() {
        let at = |line: u32, column: u32| json!({"line": line, "column": column});
        let spans = [
            json!({"class": "keyword", "range": {"start": at(1, 1), "end": at(1, 4)}}),
            json!({"class": "punctuation", "range": {"start": at(1, 4), "end": at(1, 5)}}),
            json!({"class": "comment", "range": {"start": at(1, 6), "end": at(2, 3)}}),
        ];
        assert_eq!(
            semantic_tokens(&spans, &[9, 5]),
            [0, 0, 3, 11, 0, 0, 5, 4, 12, 0, 1, 0, 2, 12, 0]
        );
    }
}
