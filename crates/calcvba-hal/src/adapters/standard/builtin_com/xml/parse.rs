//! Reading XML text into a tree, with the errors MSXML reports.

use std::collections::HashSet;

use super::dom::{Kind, Node, ParseError, is_space, line_feeds, prefix};

/// What went wrong, by the number and text Excel showed (portable-host-shm1 xmlerr), or
/// something it has not been asked about.
enum Fault {
    MissingRoot,
    /// The names of the elements still open at the end, outermost first.
    Unclosed(Vec<String>),
    EndTag {
        found: String,
        open: String,
    },
    TopLevel,
    SecondRoot,
    Quote,
    Entity(String),
    Space,
    Other,
}

impl Fault {
    fn code_and_reason(&self) -> Option<(u32, String)> {
        Some(match self {
            Self::MissingRoot => (
                0xC00C_E558,
                "XML document must have a top level element.".into(),
            ),
            Self::Unclosed(names) => (
                0xC00C_E553,
                format!("The following tags were not closed: {}.", names.join(", ")),
            ),
            Self::EndTag { found, open } => (
                0xC00C_E56D,
                format!("End tag '{found}' does not match the start tag '{open}'."),
            ),
            Self::TopLevel => (
                0xC00C_E556,
                "Invalid at the top level of the document.".into(),
            ),
            Self::SecondRoot => (
                0xC00C_E555,
                "Only one top level element is allowed in an XML document.".into(),
            ),
            Self::Quote => (
                0xC00C_E502,
                "A string literal was expected, but no opening quote character was found.".into(),
            ),
            Self::Entity(name) => (
                0xC00C_E002,
                format!("Reference to undefined entity '{name}'."),
            ),
            Self::Space => (
                0xC00C_E513,
                "Whitespace is not allowed at this location.".into(),
            ),
            Self::Other => return None,
        })
    }
}

/// A failed parse: what, and at which character (none at the end of the text).
type Failure = (Fault, Option<usize>);

pub(super) fn is_name_start(c: char) -> bool {
    c == '_' || c == ':' || c.is_alphabetic()
}

pub(super) fn is_name_char(c: char) -> bool {
    is_name_start(c) || matches!(c, '-' | '.' | '\u{B7}') || c.is_numeric() || is_combining(c)
}

/// The combining marks and extenders XML 1.0 allows in a name.
fn is_combining(c: char) -> bool {
    matches!(c, '\u{300}'..='\u{36F}' | '\u{203F}'..='\u{2040}' | '\u{483}'..='\u{486}')
}

/// The tree of `text`, node 0 the document. With `preserve` False, text of white space alone
/// is left out.
pub(super) fn parse(text: &str, preserve: bool, dtd: bool) -> Result<Vec<Node>, ParseError> {
    let chars: Vec<char> = text.trim_start_matches('\u{FEFF}').chars().collect();
    let parser = Parser {
        chars: &chars,
        at: 0,
        nodes: vec![Node::document()],
        open: Vec::new(),
        preserve,
        dtd,
    };
    parser
        .document()
        .map_err(|(fault, at)| error(&chars, &fault, at))
}

/// Line and column count from 1 and the file position from 0; an error at the end of the text
/// has none of them and no source text (Excel, xmlerr).
fn error(chars: &[char], fault: &Fault, at: Option<usize>) -> ParseError {
    let known = fault.code_and_reason();
    let unknown = known.is_none();
    let (code, reason) = known.map_or((0, String::new()), |(code, reason)| {
        (code as i32, reason + "\r\n")
    });
    let Some(at) = at.filter(|&at| at < chars.len()) else {
        return ParseError {
            unknown,
            code,
            reason,
            ..ParseError::default()
        };
    };
    let width = |range: &[char]| -> i32 {
        let units = range.iter().map(|c| c.len_utf16()).sum::<usize>();
        i32::try_from(units).unwrap_or(i32::MAX)
    };
    let start = chars[..at]
        .iter()
        .rposition(|&c| c == '\n')
        .map_or(0, |line_feed| line_feed + 1);
    let end = chars[at..]
        .iter()
        .position(|&c| matches!(c, '\r' | '\n'))
        .map_or(chars.len(), |length| at + length);
    let lines = chars[..at].iter().filter(|&&c| c == '\n').count();
    ParseError {
        unknown,
        code,
        reason,
        line: i32::try_from(lines + 1).unwrap_or(i32::MAX),
        line_position: width(&chars[start..at]) + 1,
        file_position: width(&chars[..at]),
        source_text: chars[start..end].iter().collect(),
        url: String::new(),
    }
}

/// The nodes of an XML declaration's version, encoding and standalone.
pub(super) fn declaration_attributes(data: &str) -> Vec<(String, String)> {
    let mut found = Vec::new();
    let mut rest = data;
    while let Some((name, after)) = rest.split_once('=') {
        let after = after.trim_start_matches(is_space);
        let Some(quote) = after.chars().next().filter(|c| matches!(c, '"' | '\'')) else {
            break;
        };
        let Some((value, next)) = after[1..].split_once(quote) else {
            break;
        };
        found.push((name.trim_matches(is_space).to_owned(), value.to_owned()));
        rest = next;
    }
    found
}

/// Adds an attribute to the end of an element's or declaration's.
pub(super) fn add_attribute(
    nodes: &mut Vec<Node>,
    element: usize,
    name: &str,
    namespace: &str,
    value: &str,
) -> usize {
    let mut node = Node::new(Kind::Attribute, name, "");
    node.namespace = namespace.to_owned();
    node.parent = Some(element);
    nodes.push(node);
    let id = nodes.len() - 1;
    nodes[element].attributes.push(id);
    if !value.is_empty() {
        super::dom::set_only_text(nodes, id, value);
    }
    id
}

/// How deep elements may nest: what writing and reading the tree recurses over.
const DEEPEST: usize = 1000;

struct Open {
    id: usize,
    preserve: bool,
    namespaces: Vec<(String, String)>,
}

struct Parser<'t> {
    chars: &'t [char],
    at: usize,
    nodes: Vec<Node>,
    open: Vec<Open>,
    preserve: bool,
    /// Document type declarations are read.
    dtd: bool,
}

impl Parser<'_> {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    fn starts_with(&self, text: &str) -> bool {
        text.chars()
            .enumerate()
            .all(|(index, c)| self.chars.get(self.at + index) == Some(&c))
    }

    /// The place of `text` from here on.
    fn find(&self, text: &str) -> Option<usize> {
        let wanted: Vec<char> = text.chars().collect();
        self.chars[self.at..]
            .windows(wanted.len())
            .position(|window| window == wanted)
            .map(|offset| self.at + offset)
    }

    fn here<T>(&self, fault: Fault) -> Result<T, Failure> {
        Err((fault, Some(self.at)))
    }

    fn skip_spaces(&mut self) -> bool {
        let start = self.at;
        while self.peek().is_some_and(is_space) {
            self.at += 1;
        }
        self.at > start
    }

    fn text_between(&self, start: usize, end: usize) -> String {
        self.chars[start..end].iter().collect()
    }

    fn add(&mut self, node: Node) -> usize {
        let parent = self.open.last().map_or(0, |open| open.id);
        let mut node = node;
        node.parent = Some(parent);
        self.nodes.push(node);
        let id = self.nodes.len() - 1;
        self.nodes[parent].children.push(id);
        id
    }

    fn preserves(&self) -> bool {
        self.open.last().map_or(self.preserve, |open| open.preserve)
    }

    fn document(mut self) -> Result<Vec<Node>, Failure> {
        if self.starts_with("<?xml") && self.chars.get(5).copied().is_some_and(is_space) {
            self.at = 2;
            self.instruction()?;
        }
        while let Some(c) = self.peek() {
            if c == '<' {
                self.markup()?;
            } else if !self.open.is_empty() {
                self.text()?;
            } else if is_space(c) {
                self.at += 1;
            } else {
                return self.here(Fault::TopLevel);
            }
        }
        if !self.open.is_empty() {
            let names = self.open.iter();
            let names = names.map(|open| self.nodes[open.id].name.clone()).collect();
            return Err((Fault::Unclosed(names), None));
        }
        if super::dom::document_element(&self.nodes).is_none() {
            return Err((Fault::MissingRoot, None));
        }
        Ok(self.nodes)
    }

    /// Text up to the next markup.
    fn text(&mut self) -> Result<(), Failure> {
        let mut text = String::new();
        let mut blank = true;
        while let Some(c) = self.peek().filter(|&c| c != '<') {
            match c {
                '&' => {
                    self.reference(&mut text)?;
                    blank = false;
                }
                '\r' => {
                    text.push('\n');
                    self.at += if self.starts_with("\r\n") { 2 } else { 1 };
                }
                c if is_char(c) => {
                    blank &= is_space(c);
                    text.push(c);
                    self.at += 1;
                }
                _ => return self.here(Fault::Other),
            }
        }
        if !blank || self.preserves() {
            self.add(Node::new(Kind::Text, "", &text));
        } else if let Some(open) = self.open.last() {
            match self.nodes[open.id].children.last().copied() {
                Some(last) => self.nodes[last].space_after = true,
                None => self.nodes[open.id].space_start = true,
            }
        }
        Ok(())
    }

    /// A reference, at its ampersand.
    fn reference(&mut self, text: &mut String) -> Result<(), Failure> {
        self.at += 1;
        if self.peek().is_some_and(is_space) {
            return self.here(Fault::Space);
        }
        let start = self.at;
        if self.peek() == Some('#') {
            let Some(end) = self.find(";") else {
                return self.here(Fault::Other);
            };
            let digits = self.text_between(start + 1, end);
            let code = match digits.strip_prefix('x') {
                Some(hex) => u32::from_str_radix(hex, 16),
                None => digits.parse(),
            };
            let c = code.ok().and_then(char::from_u32).filter(|&c| is_char(c));
            let Some(c) = c else {
                return self.here(Fault::Other);
            };
            text.push(c);
            self.at = end + 1;
            return Ok(());
        }
        let name = self.name()?;
        if self.peek() != Some(';') {
            return self.here(Fault::Other);
        }
        text.push(match name.as_str() {
            "lt" => '<',
            "gt" => '>',
            "amp" => '&',
            "quot" => '"',
            "apos" => '\'',
            _ => return Err((Fault::Entity(name), Some(start))),
        });
        self.at += 1;
        Ok(())
    }

    fn name(&mut self) -> Result<String, Failure> {
        match self.peek() {
            Some(c) if is_space(c) => return self.here(Fault::Space),
            Some(c) if is_name_start(c) => {}
            _ => return self.here(Fault::Other),
        }
        let start = self.at;
        while self.peek().is_some_and(is_name_char) {
            self.at += 1;
        }
        Ok(self.text_between(start, self.at))
    }

    /// Markup, at its `<`.
    fn markup(&mut self) -> Result<(), Failure> {
        if self.starts_with("<!--") {
            self.at += 4;
            let Some(end) = self.find("--") else {
                return Err((Fault::Other, None));
            };
            let data = line_feeds(&self.text_between(self.at, end));
            self.at = end;
            if !self.starts_with("-->") {
                return self.here(Fault::Other);
            }
            self.at += 3;
            self.add(Node::new(Kind::Comment, "", &data));
            return Ok(());
        }
        if self.starts_with("<![CDATA[") {
            if self.open.is_empty() {
                return self.here(Fault::Other);
            }
            self.at += 9;
            let Some(end) = self.find("]]>") else {
                return Err((Fault::Other, None));
            };
            let data = line_feeds(&self.text_between(self.at, end));
            self.at = end + 3;
            self.add(Node::new(Kind::CData, "", &data));
            return Ok(());
        }
        if self.starts_with("<!DOCTYPE") && self.dtd {
            return self.document_type();
        }
        if self.starts_with("<!") {
            return self.here(Fault::Other);
        }
        if self.starts_with("<?") {
            self.at += 2;
            if self.starts_with("xml")
                && !self
                    .chars
                    .get(self.at + 3)
                    .copied()
                    .is_some_and(is_name_char)
            {
                return self.here(Fault::Other);
            }
            return self.instruction();
        }
        if self.starts_with("</") {
            self.at += 2;
            return self.end_tag();
        }
        self.at += 1;
        self.start_tag()
    }

    /// An instruction or the XML declaration, at its target.
    fn instruction(&mut self) -> Result<(), Failure> {
        let target = self.name()?;
        let spaced = self.skip_spaces();
        let Some(end) = self.find("?>") else {
            return Err((Fault::Other, None));
        };
        if !spaced && end != self.at {
            return self.here(Fault::Other);
        }
        let data = line_feeds(&self.text_between(self.at, end));
        let data = if target == "xml" {
            data.trim_end_matches(is_space).to_owned()
        } else {
            data
        };
        self.at = end + 2;
        let id = self.add(Node::new(Kind::Instruction, &target, &data));
        if target == "xml" {
            for (name, value) in declaration_attributes(&data) {
                add_attribute(&mut self.nodes, id, &name, "", &value);
            }
        }
        Ok(())
    }

    /// A document type declaration, which is kept and not applied.
    fn document_type(&mut self) -> Result<(), Failure> {
        if !self.open.is_empty() || super::dom::document_element(&self.nodes).is_some() {
            return self.here(Fault::Other);
        }
        self.at += "<!DOCTYPE".len();
        if !self.skip_spaces() {
            return self.here(Fault::Other);
        }
        let start = self.at;
        let name = self.name()?;
        let (mut depth, mut quote) = (0, None);
        while let Some(c) = self.peek() {
            match (quote, c) {
                (Some(open), _) if open == c => quote = None,
                (Some(_), _) => {}
                (None, '"' | '\'') => quote = Some(c),
                // Entities, and attributes' default values, would change what follows.
                (None, '[') if self.find("<!ENTITY").is_some() => return self.here(Fault::Other),
                (None, '[') => depth += 1,
                (None, ']') => depth -= 1,
                (None, '>') if depth == 0 => {
                    let data = self.text_between(start, self.at);
                    self.at += 1;
                    self.add(Node::new(Kind::DocumentType, &name, &line_feeds(&data)));
                    return Ok(());
                }
                _ => {}
            }
            self.at += 1;
        }
        Err((Fault::Other, None))
    }

    /// An end tag, at its name.
    fn end_tag(&mut self) -> Result<(), Failure> {
        let start = self.at;
        let found = self.name()?;
        let Some(open) = self.open.last().map(|open| open.id) else {
            return Err((Fault::Other, Some(start)));
        };
        if self.nodes[open].name != found {
            let open = self.nodes[open].name.clone();
            return Err((Fault::EndTag { found, open }, Some(start)));
        }
        self.skip_spaces();
        if self.peek() != Some('>') {
            return self.here(Fault::Other);
        }
        self.at += 1;
        self.nodes[open].end_tag = true;
        self.open.pop();
        Ok(())
    }

    /// A start tag, at its name.
    fn start_tag(&mut self) -> Result<(), Failure> {
        let start = self.at;
        let name = self.name()?;
        if self.open.is_empty() && super::dom::document_element(&self.nodes).is_some() {
            return Err((Fault::SecondRoot, Some(start)));
        }
        let mut attributes: Vec<(String, String)> = Vec::new();
        let mut names = HashSet::new();
        let empty = loop {
            let spaced = self.skip_spaces();
            match self.peek() {
                None => return Err((Fault::Other, None)),
                Some('>') => break false,
                Some('/') if self.starts_with("/>") => break true,
                Some(c) if spaced && is_name_start(c) => {}
                Some(_) => return self.here(Fault::Other),
            }
            let name = self.name()?;
            if !names.insert(name.clone()) {
                return self.here(Fault::Other);
            }
            self.skip_spaces();
            if self.peek() != Some('=') {
                return self.here(Fault::Other);
            }
            self.at += 1;
            self.skip_spaces();
            let value = self.attribute_value()?;
            attributes.push((name, value));
        };
        self.at += if empty { 2 } else { 1 };

        let preserve = attributes
            .iter()
            .find(|(name, _)| name == "xml:space")
            .map_or(self.preserves(), |(_, value)| value == "preserve");
        let mut namespaces = Vec::new();
        for (name, value) in &attributes {
            if name == "xmlns" {
                namespaces.push((String::new(), value.clone()));
            } else if let Some(prefix) = name.strip_prefix("xmlns:") {
                namespaces.push((prefix.to_owned(), value.clone()));
            }
        }
        if self.open.len() >= DEEPEST {
            return Err((Fault::Other, Some(start)));
        }
        let id = self.add(Node::new(Kind::Element, &name, ""));
        self.open.push(Open {
            id,
            preserve,
            namespaces,
        });
        self.nodes[id].namespace = self.namespace(prefix(&name), start)?;
        for (name, value) in &attributes {
            // An attribute without a prefix is in no namespace.
            let used = prefix(name);
            let namespace = if used.is_empty() || used == "xmlns" {
                String::new()
            } else {
                self.namespace(used, start)?
            };
            add_attribute(&mut self.nodes, id, name, &namespace, value);
        }
        if empty {
            self.open.pop();
        }
        Ok(())
    }

    /// The namespace a prefix stands for in the open elements.
    fn namespace(&self, prefix: &str, at: usize) -> Result<String, Failure> {
        if prefix == "xml" {
            return Ok("http://www.w3.org/XML/1998/namespace".into());
        }
        let found = self.open.iter().rev().find_map(|open| {
            let mut declared = open.namespaces.iter();
            declared.find(|(name, _)| name == prefix)
        });
        match found {
            Some((_, uri)) => Ok(uri.clone()),
            None if prefix.is_empty() => Ok(String::new()),
            None => Err((Fault::Other, Some(at))),
        }
    }

    /// A quoted value, white space in it as spaces.
    fn attribute_value(&mut self) -> Result<String, Failure> {
        let quote = match self.peek() {
            Some(c @ ('"' | '\'')) => c,
            None => return Err((Fault::Other, None)),
            Some(_) => return self.here(Fault::Quote),
        };
        self.at += 1;
        let mut value = String::new();
        loop {
            match self.peek() {
                None => return Err((Fault::Other, None)),
                Some(c) if c == quote => break,
                Some('<') => return self.here(Fault::Other),
                Some('&') => self.reference(&mut value)?,
                Some(c) if is_space(c) => {
                    value.push(' ');
                    self.at += if self.starts_with("\r\n") { 2 } else { 1 };
                }
                Some(c) if is_char(c) => {
                    value.push(c);
                    self.at += 1;
                }
                Some(_) => return self.here(Fault::Other),
            }
        }
        self.at += 1;
        Ok(value)
    }
}

/// The characters XML 1.0 allows.
fn is_char(c: char) -> bool {
    !matches!(c, '\0'..='\u{8}' | '\u{B}' | '\u{C}' | '\u{E}'..='\u{1F}' | '\u{FFFE}' | '\u{FFFF}')
}
