//! Reading XML text into a tree, with the errors MSXML reports.

use std::collections::HashSet;

use super::dom::{Kind, Node, ParseError, is_space, line_feeds, prefix};

/// What went wrong, by the number and text Excel showed (portable-host-shm1 xmlerr,
/// portable-host-cpa1 c6a), or something it has not been asked about.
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
    CommentSyntax,
    NameStart,
    NameCharacter,
    ValueCharacter,
    TextCharacter,
    /// Text stops at half a character: the text before and at it is all the source there is.
    HalfCharacter,
    MissingSpace,
    Semicolon,
    ReferenceCharacter,
    CharacterNumber,
    EndTagHere,
    DuplicateAttribute,
    Declaration,
    Version,
    NoVersion,
    CDataEnd,
    UnclosedInstruction,
    UnclosedStartTag,
    UnclosedEndTag,
    UnclosedValue,
    UnclosedComment,
    UnclosedCData,
    Prefix(String),
    EmptyPrefix,
    ProhibitedType,
    Undeclared(String),
    TooDeep,
    Other,
}

impl Fault {
    fn code_and_reason(&self) -> Option<(u32, String)> {
        let (code, text) = match self {
            Self::MissingRoot => (0xE558, "XML document must have a top level element."),
            Self::Unclosed(names) => {
                let text = format!("The following tags were not closed: {}.", names.join(", "));
                return Some((0xC00C_E553, text));
            }
            Self::EndTag { found, open } => {
                let text = format!("End tag '{found}' does not match the start tag '{open}'.");
                return Some((0xC00C_E56D, text));
            }
            Self::TopLevel => (0xE556, "Invalid at the top level of the document."),
            Self::SecondRoot => (
                0xE555,
                "Only one top level element is allowed in an XML document.",
            ),
            Self::Quote => (
                0xE502,
                "A string literal was expected, but no opening quote character was found.",
            ),
            Self::Entity(name) => {
                return Some((
                    0xC00C_E002,
                    format!("Reference to undefined entity '{name}'."),
                ));
            }
            Self::Space => (0xE513, "Whitespace is not allowed at this location."),
            Self::CommentSyntax => (0xE503, "Incorrect syntax was used in a comment."),
            Self::NameStart => (0xE504, "A name was started with an invalid character."),
            Self::NameCharacter => (0xE505, "A name contained an invalid character."),
            Self::ValueCharacter => (
                0xE506,
                "The character '<' cannot be used in an attribute value.",
            ),
            Self::TextCharacter | Self::HalfCharacter => {
                (0xE508, "An invalid character was found in text content.")
            }
            Self::MissingSpace => (0xE509, "Required white space was missing."),
            Self::Semicolon => (0xE50D, "A semi colon character was expected."),
            Self::ReferenceCharacter => (
                0xE50E,
                "An invalid character was found inside an entity reference.",
            ),
            Self::CharacterNumber => (0xE51F, "Invalid unicode character."),
            Self::EndTagHere => (0xE552, "End tag was not expected at this location."),
            Self::DuplicateAttribute => (0xE554, "Duplicate attribute."),
            Self::Declaration => (0xE557, "Invalid xml declaration."),
            Self::Version => (0xE57F, "Invalid version number."),
            Self::NoVersion => (
                0xE569,
                "The 'version' attribute is required at this location.",
            ),
            Self::CDataEnd => (
                0xE55C,
                "The literal string ']]>' is not allowed in element content.",
            ),
            Self::UnclosedInstruction => (0xE55D, "Processing instruction was not closed."),
            Self::UnclosedStartTag => (0xE55E, "Element was not closed."),
            Self::UnclosedEndTag => (0xE55F, "End element was missing the character '>'."),
            Self::UnclosedValue => (0xE560, "A string literal was not closed."),
            Self::UnclosedComment => (0xE561, "A comment was not closed."),
            Self::UnclosedCData => (0xE564, "A CDATA section was not closed."),
            Self::Prefix(prefix) => {
                let text = format!("Reference to undeclared namespace prefix: '{prefix}'.");
                return Some((0xC00C_E01D, text));
            }
            Self::EmptyPrefix => (0xE027, "Only a default namespace can have an empty URI."),
            Self::ProhibitedType => (0xE584, "DTD is prohibited."),
            Self::Undeclared(name) => {
                let text =
                    format!("The element '{name}' is used but not declared in the DTD/Schema.");
                return Some((0xC00C_E00D, text));
            }
            Self::TooDeep => (
                0xE586,
                "Operation aborted: MaxElementDepth constraint violated.",
            ),
            Self::Other => return None,
        };
        Some((0xC00C_0000 | code, text.to_owned()))
    }
}

/// A failed parse: what, and at which character, for a failure that has a place.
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

/// How a document is read.
#[derive(Clone, Copy)]
pub(super) struct Reading {
    /// Text of white space alone is kept.
    pub preserve: bool,
    /// A document type declaration is an error.
    pub prohibit_type: bool,
    /// A document with a document type must keep to it.
    pub validate: bool,
    /// How deep elements may nest.
    pub deepest: Option<usize>,
}

/// In the text to parse, half of a character that UTF-16 writes as two units.
pub(super) const HALF_CHARACTER: char = '\u{FFFF}';

/// The tree of `text`, node 0 the document.
pub(super) fn parse(text: &str, reading: Reading) -> Result<Vec<Node>, ParseError> {
    let chars: Vec<char> = text.trim_start_matches('\u{FEFF}').chars().collect();
    let parser = Parser {
        chars: &chars,
        at: 0,
        nodes: vec![Node::document()],
        open: Vec::new(),
        reading,
        declared: None,
    };
    parser
        .document()
        .map_err(|(fault, at)| error(&chars, &fault, at))
}

/// Line and column count from 1 and the file position from 0; an error without a place has none
/// of them and no source text (Excel, xmlerr).
fn error(chars: &[char], fault: &Fault, at: Option<usize>) -> ParseError {
    let known = fault.code_and_reason();
    let unknown = known.is_none();
    let (code, reason) = known.map_or((0, String::new()), |(code, reason)| {
        (code as i32, reason + "\r\n")
    });
    let Some(at) = at else {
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
    let end = if matches!(fault, Fault::HalfCharacter) {
        at
    } else {
        end
    };
    let lines = chars[..at].iter().filter(|&&c| c == '\n').count();
    ParseError {
        unknown,
        code,
        reason,
        line: i32::try_from(lines + 1).unwrap_or(i32::MAX),
        line_position: width(&chars[start..at]) + 1,
        file_position: width(&chars[..at]),
        source_text: chars[start..end]
            .iter()
            .collect::<String>()
            .encode_utf16()
            .collect(),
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
    reading: Reading,
    /// The elements the document type declares, when the document must keep to it.
    declared: Option<HashSet<String>>,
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
        self.open
            .last()
            .map_or(self.reading.preserve, |open| open.preserve)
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
                ']' if self.starts_with("]]>") => return self.here(Fault::CDataEnd),
                c if is_char(c) => {
                    blank &= is_space(c);
                    text.push(c);
                    self.at += 1;
                }
                _ => return self.bad_character(),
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

    /// A character text may not have, at it; half of one shows itself at what follows it.
    fn bad_character<T>(&self) -> Result<T, Failure> {
        if self.peek() == Some(HALF_CHARACTER) {
            return Err((Fault::HalfCharacter, Some(self.at + 1)));
        }
        self.here(Fault::TextCharacter)
    }

    /// A reference, at its ampersand.
    fn reference(&mut self, text: &mut String) -> Result<(), Failure> {
        self.at += 1;
        if self.peek().is_some_and(is_space) {
            return self.here(Fault::Space);
        }
        let start = self.at;
        if self.peek() == Some('#') {
            self.at += 1;
            let radix = if self.peek() == Some('x') {
                self.at += 1;
                16
            } else {
                10
            };
            let mut code = 0_u32;
            while let Some(digit) = self.peek().and_then(|c| c.to_digit(radix)) {
                code = code.saturating_mul(radix).saturating_add(digit);
                self.at += 1;
            }
            return match self.peek() {
                None => self.here(Fault::Other),
                Some(';') => match char::from_u32(code).filter(|&c| is_char(c)) {
                    Some(c) => {
                        text.push(c);
                        self.at += 1;
                        Ok(())
                    }
                    None => self.here(Fault::CharacterNumber),
                },
                Some(_) => self.here(Fault::ReferenceCharacter),
            };
        }
        let name = self.name()?;
        match self.peek() {
            Some(';') => {}
            None => return self.here(Fault::Other),
            Some(_) => return self.here(Fault::Semicolon),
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
            Some(_) => return self.here(Fault::NameStart),
            None => return self.here(Fault::Other),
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
            let Some(end) = self.find("--").filter(|end| end + 2 < self.chars.len()) else {
                return self.here(Fault::UnclosedComment);
            };
            let data = line_feeds(&self.text_between(self.at, end));
            self.at = end + 2;
            if self.peek() != Some('>') {
                return self.here(Fault::CommentSyntax);
            }
            self.at += 1;
            self.add(Node::new(Kind::Comment, "", &data));
            return Ok(());
        }
        if self.starts_with("<![CDATA[") {
            if self.open.is_empty() {
                return self.here(Fault::Other);
            }
            self.at += 9;
            let Some(end) = self.find("]]>") else {
                return self.here(Fault::UnclosedCData);
            };
            let data = line_feeds(&self.text_between(self.at, end));
            self.at = end + 3;
            self.add(Node::new(Kind::CData, "", &data));
            return Ok(());
        }
        if self.starts_with("<!DOCTYPE") {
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
                return self.here(Fault::Declaration);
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
        let start = self.at;
        let target = self.name()?;
        let spaced = self.skip_spaces();
        let Some(end) = self.find("?>") else {
            return Err((Fault::UnclosedInstruction, Some(start)));
        };
        if !spaced && end != self.at {
            return self.here(Fault::Other);
        }
        let text = line_feeds(&self.text_between(self.at, end));
        if target != "xml" {
            self.at = end + 2;
            self.add(Node::new(Kind::Instruction, &target, &text));
            return Ok(());
        }
        let attributes = declaration_attributes(&text);
        match attributes.first() {
            Some((name, version)) if name == "version" => {
                if version != "1.0" {
                    let quote = self.chars[self.at..end]
                        .iter()
                        .position(|c| matches!(c, '"' | '\''));
                    return Err((Fault::Version, quote.map(|quote| self.at + quote + 1)));
                }
            }
            _ => return self.here(Fault::NoVersion),
        }
        self.at = end + 2;
        // Written again with double quotes (Excel, c6b).
        let data = attributes
            .iter()
            .map(|(name, value)| format!("{name}=\"{value}\""))
            .collect::<Vec<_>>()
            .join(" ");
        let id = self.add(Node::new(Kind::Instruction, &target, &data));
        for (name, value) in attributes {
            add_attribute(&mut self.nodes, id, &name, "", &value);
        }
        Ok(())
    }

    /// A document type declaration, which is kept; of what it declares only the elements' names
    /// are used, to find one that it does not.
    fn document_type(&mut self) -> Result<(), Failure> {
        if !self.open.is_empty() || super::dom::document_element(&self.nodes).is_some() {
            return self.here(Fault::Other);
        }
        self.at += "<!DOCTYPE".len();
        if !self.skip_spaces() {
            return self.here(Fault::Other);
        }
        if self.reading.prohibit_type {
            return self.here(Fault::ProhibitedType);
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
                    let after = data[name.len()..].trim_start_matches(is_space);
                    let external = ["SYSTEM", "PUBLIC"].iter().any(|id| after.starts_with(id));
                    if self.reading.validate && !external {
                        let declared = data.split("<!ELEMENT").skip(1).filter_map(|rest| {
                            let rest = rest.trim_start_matches(is_space);
                            rest.split(is_space).next().map(str::to_owned)
                        });
                        self.declared = Some(declared.collect());
                    }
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
        self.skip_spaces();
        match self.peek() {
            Some('>') => {}
            None => return Err((Fault::UnclosedEndTag, Some(start))),
            Some(_) => return self.here(Fault::Other),
        }
        let Some(open) = self.open.last().map(|open| open.id) else {
            return Err((Fault::EndTagHere, Some(start)));
        };
        if self.nodes[open].name != found {
            let open = self.nodes[open].name.clone();
            return Err((Fault::EndTag { found, open }, Some(start)));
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
        if self
            .reading
            .deepest
            .is_some_and(|deepest| self.open.len() >= deepest)
        {
            return Err((Fault::TooDeep, Some(start)));
        }
        let mut attributes: Vec<(String, String)> = Vec::new();
        // The start of the name or value before.
        let mut mark = start;
        let empty = loop {
            let spaced = self.skip_spaces();
            match self.peek() {
                None => return Err((Fault::UnclosedStartTag, Some(mark))),
                Some('>') => break false,
                Some('/') if self.starts_with("/>") => break true,
                Some(_) if spaced => {}
                Some(_) if attributes.is_empty() => return self.here(Fault::NameCharacter),
                Some(_) => return self.here(Fault::MissingSpace),
            }
            mark = self.at;
            let name = self.name()?;
            let spaced = self.skip_spaces();
            match self.peek() {
                Some('=') => {}
                None => return Err((Fault::UnclosedStartTag, Some(mark))),
                Some(_) if spaced => return self.here(Fault::Other),
                Some(_) => return self.here(Fault::NameCharacter),
            }
            self.at += 1;
            self.skip_spaces();
            mark = self.at;
            let value = self.attribute_value()?;
            attributes.push((name, value));
        };
        self.at += if empty { 2 } else { 1 };
        let mut names = HashSet::new();
        if !attributes.iter().all(|(name, _)| names.insert(name)) {
            return self.here(Fault::DuplicateAttribute);
        }
        if attributes
            .iter()
            .any(|(name, value)| name.starts_with("xmlns:") && value.is_empty())
        {
            return self.here(Fault::EmptyPrefix);
        }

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
        self.nodes[id].namespace = self.namespace(prefix(&name))?;
        for (name, value) in &attributes {
            // An attribute without a prefix is in no namespace.
            let used = prefix(name);
            let namespace = if used.is_empty() || used == "xmlns" {
                String::new()
            } else {
                self.namespace(used)?
            };
            add_attribute(&mut self.nodes, id, name, &namespace, value);
        }
        if self
            .declared
            .as_ref()
            .is_some_and(|declared| !declared.contains(&name))
        {
            return self.here(Fault::Undeclared(name));
        }
        if empty {
            self.open.pop();
        }
        Ok(())
    }

    /// The namespace a prefix stands for in the open elements.
    fn namespace(&self, prefix: &str) -> Result<String, Failure> {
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
            None => self.here(Fault::Prefix(prefix.to_owned())),
        }
    }

    /// A quoted value, white space in it as spaces.
    fn attribute_value(&mut self) -> Result<String, Failure> {
        let quote = match self.peek() {
            Some(c @ ('"' | '\'')) => c,
            None => return self.here(Fault::Other),
            Some(_) => return self.here(Fault::Quote),
        };
        self.at += 1;
        let start = self.at;
        let mut value = String::new();
        loop {
            match self.peek() {
                None => return Err((Fault::UnclosedValue, Some(start))),
                Some(c) if c == quote => break,
                Some('<') => return self.here(Fault::ValueCharacter),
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
