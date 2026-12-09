//! The portable MSXML DOM: a parsed document held as an arena of nodes in document order, node
//! handles over it, and the XPath subset `selectNodes` and `selectSingleNode` answer.

use std::{
    cell::RefCell,
    collections::HashMap,
    rc::{Rc, Weak},
};

use calcvba_com::DynamicCallArg;
use calcvba_runtime::{ObjectRef, ObjectRefExt, Variant, variant_to_vba_string};
use roxmltree::{Document, NodeType};

use super::{BuiltinObject, StandardHostServices, argument, fault};
use crate::{HalResult, model::CapabilityId};

/// The node types the portable DOM keeps, numbered as `nodeType` gives them.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::adapters::standard) enum NodeKind {
    Element = 1,
    Attribute = 2,
    Text = 3,
    Instruction = 7,
    Comment = 8,
    Document = 9,
}

struct XmlNode {
    kind: NodeKind,
    /// An element's tag as written (with any prefix), or an instruction's target.
    name: String,
    /// The local name of an element in no namespace: the only elements name tests match.
    plain: Option<String>,
    /// A text node's text, a comment's content or an instruction's value.
    value: String,
    /// An element's or the document's `text`: its descendant text, trimmed.
    text: String,
    /// Attributes as written: the name with any prefix, and the value.
    attributes: Vec<(String, String)>,
    parent: Option<usize>,
    children: Vec<usize>,
}

/// A parsed document: node 0 is the document node, the rest follow in document order.
struct XmlSource {
    nodes: Vec<XmlNode>,
    /// The document holds a CDATA section, which the arena merges into text: child and sibling
    /// lists could differ from MSXML's.
    opaque: bool,
    /// The document starts with an XML declaration, which the arena does not model either: the
    /// document node's own child list could differ.
    declared: bool,
    identities: RefCell<HashMap<Target, i32>>,
    /// The DOMDocument object, for a root element's `parentNode` and `ownerDocument`.
    document: RefCell<Option<(i32, Weak<BuiltinObject>)>>,
}

/// A node, or one of an element's attributes (by its index on the element). The derived order
/// is document order for nodes of one kind.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Target {
    Node(usize),
    Attribute(usize, usize),
}

/// A handle on one node of a parsed document.
pub(in crate::adapters::standard) struct XmlElement {
    source: Rc<XmlSource>,
    target: Target,
    pub kind: NodeKind,
}

/// One location step of the XPath subset the portable DOM answers.
struct Step<'q> {
    /// Taken from every descendant-or-self node (`//`), not just the context.
    descend: bool,
    axis: Axis,
    /// The name test: a name or `*` (unused for `.` and `..`).
    name: &'q str,
    predicates: Vec<Predicate<'q>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Axis {
    Child,
    Attribute,
    SelfNode,
    Parent,
}

enum Predicate<'q> {
    HasAttribute(&'q str),
    AttributeEquals(&'q str, String),
    HasChild(&'q str),
    ChildEquals(&'q str, String),
}

/// XML white space.
fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\n')
}

impl XmlSource {
    /// The document as an arena. With `preserve` False, text nodes of white space alone are
    /// left out ("Extraneous white space characters are stripped", MSXML preserveWhiteSpace).
    fn parse(xml: &str, preserve: bool) -> Option<Self> {
        let document = Document::parse(xml).ok()?;
        let mut nodes: Vec<XmlNode> = Vec::new();
        let mut pending = vec![(document.root(), None::<usize>)];
        while let Some((node, parent)) = pending.pop() {
            let kind = match node.node_type() {
                NodeType::Root => NodeKind::Document,
                NodeType::Element => NodeKind::Element,
                NodeType::Text => NodeKind::Text,
                NodeType::Comment => NodeKind::Comment,
                NodeType::PI => NodeKind::Instruction,
            };
            let value = match node.pi() {
                Some(instruction) => instruction.value.unwrap_or_default(),
                None => node.text().unwrap_or_default(),
            };
            if kind == NodeKind::Text && !preserve && value.chars().all(is_space) {
                continue;
            }
            let name = match (kind, node.pi()) {
                (_, Some(instruction)) => instruction.target,
                (NodeKind::Element, _) => xml[node.range().start + 1..]
                    .split([' ', '\t', '\r', '\n', '/', '>'])
                    .next()
                    .unwrap_or_default(),
                _ => "",
            };
            let text: String = if matches!(kind, NodeKind::Element | NodeKind::Document) {
                node.descendants()
                    .filter(roxmltree::Node::is_text)
                    .filter_map(|node| node.text())
                    .collect()
            } else {
                String::new()
            };
            let index = nodes.len();
            nodes.push(XmlNode {
                kind,
                name: name.to_owned(),
                plain: (kind == NodeKind::Element && node.tag_name().namespace().is_none())
                    .then(|| node.tag_name().name().to_owned()),
                value: value.to_owned(),
                text: text.trim_matches(is_space).to_owned(),
                attributes: node
                    .attributes()
                    .map(|attribute| {
                        (
                            xml[attribute.range_qname()].to_owned(),
                            attribute.value().to_owned(),
                        )
                    })
                    .collect(),
                parent,
                children: Vec::new(),
            });
            if let Some(parent) = parent {
                nodes[parent].children.push(index);
            }
            // Visit children in order: the last is pushed first.
            let children: Vec<_> = node.children().collect();
            pending.extend(children.into_iter().rev().map(|child| (child, Some(index))));
        }
        Some(Self {
            nodes,
            opaque: xml.contains("<![CDATA["),
            declared: xml.trim_start_matches('\u{feff}').starts_with("<?xml"),
            identities: RefCell::default(),
            document: RefCell::default(),
        })
    }

    /// A document with no nodes but the document node: before a load, or after one fails.
    fn empty() -> Self {
        Self {
            nodes: vec![XmlNode {
                kind: NodeKind::Document,
                name: String::new(),
                plain: None,
                value: String::new(),
                text: String::new(),
                attributes: Vec::new(),
                parent: None,
                children: Vec::new(),
            }],
            opaque: false,
            declared: false,
            identities: RefCell::default(),
            document: RefCell::default(),
        }
    }

    fn matches_name(&self, index: usize, name: &str) -> bool {
        let node = &self.nodes[index];
        node.kind == NodeKind::Element && (name == "*" || node.plain.as_deref() == Some(name))
    }

    /// XPath's string-value of a node: its descendant text, untrimmed.
    fn string_value(&self, index: usize) -> String {
        let node = &self.nodes[index];
        match node.kind {
            NodeKind::Text | NodeKind::Comment | NodeKind::Instruction => node.value.clone(),
            _ => node
                .children
                .iter()
                .filter(|&&child| {
                    matches!(self.nodes[child].kind, NodeKind::Text | NodeKind::Element)
                })
                .map(|&child| self.string_value(child))
                .collect(),
        }
    }

    /// The element descendants of `index` (not itself) a name test matches, in document order.
    fn descendants_named(&self, index: usize, name: &str) -> Vec<usize> {
        let mut found = Vec::new();
        let mut pending: Vec<usize> = self.nodes[index].children.iter().rev().copied().collect();
        while let Some(node) = pending.pop() {
            if self.matches_name(node, name) {
                found.push(node);
            }
            pending.extend(self.nodes[node].children.iter().rev().copied());
        }
        found
    }
}

impl XmlElement {
    /// The document node of `xml`, or `None` when it does not parse.
    pub fn parse(xml: &str, preserve: bool) -> Option<Self> {
        let source = Rc::new(XmlSource::parse(xml, preserve)?);
        Some(Self::at(&source, Target::Node(0)))
    }

    /// The document node of an empty document.
    pub fn empty() -> Self {
        Self::at(&Rc::new(XmlSource::empty()), Target::Node(0))
    }

    fn at(source: &Rc<XmlSource>, target: Target) -> Self {
        let kind = match target {
            Target::Node(index) => source.nodes[index].kind,
            Target::Attribute(..) => NodeKind::Attribute,
        };
        Self {
            source: source.clone(),
            target,
            kind,
        }
    }

    /// Ties the parsed document to its DOMDocument object, so a root element's `parentNode`
    /// and every node's `ownerDocument` give that object back.
    pub fn link_document(&self, identity: i32, document: Weak<BuiltinObject>) {
        *self.source.document.borrow_mut() = Some((identity, document));
    }

    pub fn identity(&self, host: &StandardHostServices) -> HalResult<i32> {
        let mut identities = self.source.identities.borrow_mut();
        if let Some(&identity) = identities.get(&self.target) {
            return Ok(identity);
        }
        let identity = host
            .borrow_projection(CapabilityId::ComActivationDispatch, "create_object")?
            .allocate_handle();
        identities.insert(self.target, identity);
        Ok(identity)
    }

    fn index(&self) -> Option<usize> {
        match self.target {
            Target::Node(index) => Some(index),
            Target::Attribute(..) => None,
        }
    }

    fn attribute(&self) -> Option<&(String, String)> {
        match self.target {
            Target::Attribute(owner, index) => self.source.nodes[owner].attributes.get(index),
            Target::Node(_) => None,
        }
    }

    /// The name `getNamedItem` and `nodeName` answer: the tag or attribute name as written, an
    /// instruction's target, or "#text", "#comment" or "#document".
    pub fn name(&self) -> String {
        match (self.kind, self.attribute(), self.index()) {
            (_, Some((name, _)), _) => name.clone(),
            (NodeKind::Text, ..) => "#text".to_owned(),
            (NodeKind::Comment, ..) => "#comment".to_owned(),
            (NodeKind::Document, ..) => "#document".to_owned(),
            (_, _, Some(index)) => self.source.nodes[index].name.clone(),
            _ => String::new(),
        }
    }

    /// `text`: an element's or the document's descendant text, trimmed; an attribute's value; a
    /// text node's, comment's or instruction's value.
    fn text(&self) -> String {
        if let Some((_, value)) = self.attribute() {
            return value.clone();
        }
        let Some(index) = self.index() else {
            return String::new();
        };
        let node = &self.source.nodes[index];
        match node.kind {
            NodeKind::Element | NodeKind::Document => node.text.clone(),
            _ => node.value.clone(),
        }
    }

    /// `nodeValue`: Null for an element or the document, the value otherwise.
    fn value(&self) -> Variant {
        match self.kind {
            NodeKind::Element | NodeKind::Document => Variant::null(),
            _ => Variant::from_string(self.text()),
        }
    }

    /// The object for `target`: a node handle, or for the document node the DOMDocument
    /// (Nothing once that object is gone).
    fn retain_target(&self, host: &StandardHostServices, target: Target) -> HalResult<Variant> {
        if target == Target::Node(0) {
            let document = self.source.document.borrow();
            let object = document.as_ref().and_then(|(identity, document)| {
                document
                    .upgrade()
                    .map(|state| ObjectRef::from_compat_identity_with_local_state(*identity, state))
            });
            return Ok(object.map_or_else(Variant::nothing, Variant::from_object_ref));
        }
        BuiltinObject::Element(Self::at(&self.source, target)).retain(host)
    }

    fn retain_node(&self, host: &StandardHostServices, index: Option<usize>) -> HalResult<Variant> {
        index.map_or_else(
            || Ok(Variant::nothing()),
            |index| self.retain_target(host, Target::Node(index)),
        )
    }

    fn list(
        &self,
        host: &StandardHostServices,
        targets: impl IntoIterator<Item = Target>,
        named: bool,
    ) -> HalResult<Variant> {
        let items = targets
            .into_iter()
            .map(|target| self.retain_target(host, target))
            .collect::<HalResult<Vec<_>>>()?;
        BuiltinObject::NodeList {
            items,
            cursor: RefCell::default(),
            named,
        }
        .retain(host)
    }

    /// The document's root element, or Nothing.
    pub fn document_element(&self, host: &StandardHostServices) -> HalResult<Variant> {
        let root = self.source.nodes[0]
            .children
            .iter()
            .copied()
            .find(|&child| self.source.nodes[child].kind == NodeKind::Element);
        self.retain_node(host, root)
    }

    /// Refuses a child or sibling list the arena may not hold as MSXML does: one in a document
    /// with a CDATA section, the document node's own list after an XML declaration, and an
    /// attribute's.
    fn exact_list(&self, host: &StandardHostServices, owner: Option<usize>) -> HalResult<()> {
        let inexact = match owner {
            None => true,
            Some(owner) => self.source.opaque || owner == 0 && self.source.declared,
        };
        if inexact {
            return Err(host.unsupported(CapabilityId::ComActivationDispatch, "xml_node_list"));
        }
        Ok(())
    }

    /// The node members the portable DOM answers, or `None` for another member.
    pub fn member(
        &self,
        host: &StandardHostServices,
        member: &str,
        args: &[DynamicCallArg],
    ) -> HalResult<Option<Variant>> {
        let nodes = &self.source.nodes;
        let index = self.index();
        let parent = index.and_then(|index| nodes[index].parent);
        let children = index.map_or(&[][..], |index| nodes[index].children.as_slice());
        let sibling = |offset: isize| -> HalResult<Option<usize>> {
            if index.is_none() {
                self.exact_list(host, None)?;
            }
            // The document has no siblings.
            let Some(parent) = parent else {
                return Ok(None);
            };
            self.exact_list(host, Some(parent))?;
            let siblings = &nodes[parent].children;
            Ok(siblings
                .iter()
                .position(|&node| Some(node) == index)
                .and_then(|at| at.checked_add_signed(offset))
                .and_then(|at| siblings.get(at).copied()))
        };
        let value = match (member, args.is_empty()) {
            ("nodename", true) => Variant::from_string(self.name()),
            ("nodetype", true) => Variant::from_i32(self.kind as i32),
            ("nodevalue", true) => self.value(),
            ("text", true) => Variant::from_string(self.text()),
            ("haschildnodes", true) => {
                self.exact_list(host, index)?;
                Variant::from_bool(!children.is_empty())
            }
            // "If there are no children, this property returns an empty node list."
            ("childnodes", true) => {
                self.exact_list(host, index)?;
                let targets = children.iter().map(|&child| Target::Node(child));
                return self.list(host, targets, false).map(Some);
            }
            ("firstchild" | "lastchild", true) => {
                self.exact_list(host, index)?;
                let child = if member == "firstchild" {
                    children.first()
                } else {
                    children.last()
                };
                self.retain_node(host, child.copied())?
            }
            ("nextsibling", true) => self.retain_node(host, sibling(1)?)?,
            ("previoussibling", true) => self.retain_node(host, sibling(-1)?)?,
            // "Attribute, Document, DocumentFragment, Entity, and Notation nodes return Null";
            // a root element's parent is the document.
            ("parentnode", true) => self.retain_node(host, parent)?,
            ("ownerdocument", true) if index == Some(0) => Variant::nothing(),
            ("ownerdocument", true) => self.retain_target(host, Target::Node(0))?,
            ("attributes", true) => match (self.kind, index) {
                (NodeKind::Element, Some(owner)) => {
                    let count = nodes[owner].attributes.len();
                    let targets = (0..count).map(|attribute| Target::Attribute(owner, attribute));
                    return self.list(host, targets, true).map(Some);
                }
                (NodeKind::Instruction, _) => {
                    return Err(
                        host.unsupported(CapabilityId::ComActivationDispatch, "xml_attributes")
                    );
                }
                _ => Variant::nothing(),
            },
            ("getattribute", false) if self.kind == NodeKind::Element => {
                self.get_attribute(host, args)?
            }
            ("getelementsbytagname", false)
                if matches!(self.kind, NodeKind::Element | NodeKind::Document) =>
            {
                let name = variant_to_vba_string(argument(host, args, "tagName")?)
                    .map_err(|_| fault(host, 13))?;
                let found = index.map_or_else(Vec::new, |index| {
                    self.source.descendants_named(index, &name.as_str())
                });
                return self
                    .list(host, found.into_iter().map(Target::Node), false)
                    .map(Some);
            }
            ("selectnodes" | "selectsinglenode", false)
                if matches!(self.kind, NodeKind::Element | NodeKind::Document) =>
            {
                self.select(host, args, member == "selectnodes")?
            }
            _ => return Ok(None),
        };
        Ok(Some(value))
    }

    /// `selectSingleNode` (the first match or Nothing) and `selectNodes` (every match, in
    /// document order; "if no nodes are selected, returns an empty collection").
    fn select(
        &self,
        host: &StandardHostServices,
        args: &[DynamicCallArg],
        all: bool,
    ) -> HalResult<Variant> {
        let query = variant_to_vba_string(argument(host, args, "queryString")?)
            .map_err(|_| fault(host, 13))?;
        let query = query.as_str();
        let (absolute, steps) = parse_query(&query).ok_or_else(|| fault(host, 438))?;
        let context = match self.index() {
            _ if absolute => 0,
            Some(index) => index,
            None => return Err(fault(host, 438)),
        };
        let found = evaluate(&self.source, context, &steps);
        if all {
            return self.list(host, found, false);
        }
        found.first().map_or_else(
            || Ok(Variant::nothing()),
            |&target| self.retain_target(host, target),
        )
    }

    /// `getAttribute(name)`: the value, or Null when the element has no such attribute.
    fn get_attribute(
        &self,
        host: &StandardHostServices,
        args: &[DynamicCallArg],
    ) -> HalResult<Variant> {
        let name =
            variant_to_vba_string(argument(host, args, "name")?).map_err(|_| fault(host, 13))?;
        let name = name.as_str();
        Ok(self
            .index()
            .and_then(|index| {
                self.source.nodes[index]
                    .attributes
                    .iter()
                    .find(|(qname, _)| *qname == name.as_str())
            })
            .map_or_else(Variant::null, |(_, value)| {
                Variant::from_string(value.as_str())
            }))
    }
}

/// The text of the file `DOMDocument.load` names, or `None` when it cannot be read or decoded
/// ("Returns True if the load succeeded; False if the load failed"). A path or a file: URL goes
/// through the file facet; other URLs need the network and are refused.
pub(super) fn read_file(
    host: &StandardHostServices,
    source: &Variant,
) -> HalResult<Option<String>> {
    const OPERATION: &str = "xml_load";
    let text = variant_to_vba_string(source).map_err(|_| fault(host, 13))?;
    let text = text.as_str();
    let lower = text.to_ascii_lowercase();
    if ["http:", "https:", "ftp:"]
        .iter()
        .any(|scheme| lower.starts_with(scheme))
    {
        return Err(host.unsupported(CapabilityId::ComActivationDispatch, OPERATION));
    }
    let path = if lower.starts_with("file://") {
        file_url_path(host, &text["file://".len()..])
            .ok_or_else(|| host.unsupported(CapabilityId::FileSystemIo, OPERATION))?
    } else {
        text.to_owned()
    };
    let path = super::com_file_path(
        host,
        Some(&Variant::from_string(path.as_str())),
        OPERATION,
        false,
    )?;
    Ok(std::fs::read(path).ok().and_then(|bytes| decode(&bytes)))
}

/// The path a "file://" URL names (RFC 8089), given what follows "file://": an empty or
/// "localhost" authority is the local machine, with "/C:/..." a drive path in the Windows
/// persona and "/tmp/..." an absolute path natively; another authority is a UNC server in the
/// Windows persona. `None` for what this mapping does not settle: a native UNC authority, a
/// Windows-persona path without a drive, or an escape that is not an ASCII character.
fn file_url_path(host: &StandardHostServices, rest: &str) -> Option<String> {
    let split = rest.find('/').unwrap_or(rest.len());
    let (authority, path) = rest.split_at(split);
    let path = percent_decoded(path)?;
    let windows = host.uses_windows_paths();
    if !authority.is_empty() && !authority.eq_ignore_ascii_case("localhost") {
        let valid = authority
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_'));
        return (windows && valid).then(|| format!("\\\\{authority}{path}"));
    }
    if !windows {
        return Some(path);
    }
    let drive = path.strip_prefix('/')?;
    let bytes = drive.as_bytes();
    (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
        .then(|| drive.to_owned())
}

/// `text` with each "%XX" escape of an ASCII character decoded; `None` for a malformed escape
/// or one of a non-ASCII byte, whose character encoding the URL does not state.
fn percent_decoded(text: &str) -> Option<String> {
    let mut decoded = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(index) = rest.find('%') {
        decoded.push_str(&rest[..index]);
        let byte = u8::from_str_radix(rest.get(index + 1..index + 3)?, 16).ok()?;
        if !byte.is_ascii() || rest.as_bytes()[index + 1] == b'+' {
            return None;
        }
        decoded.push(char::from(byte));
        rest = &rest[index + 3..];
    }
    decoded.push_str(rest);
    Some(decoded)
}

/// An XML file's text: a byte order mark (UTF-8, UTF-16) or the declared encoding (UTF-8 when
/// none is declared); `None` for an encoding the portable DOM does not read.
fn decode(bytes: &[u8]) -> Option<String> {
    let utf16 = |rest: &[u8], unit: fn([u8; 2]) -> u16| {
        let (units, odd) = rest.as_chunks::<2>();
        odd.is_empty()
            .then(|| String::from_utf16(&units.iter().copied().map(unit).collect::<Vec<_>>()))?
            .ok()
    };
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8(rest.to_vec()).ok();
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return utf16(rest, u16::from_le_bytes);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return utf16(rest, u16::from_be_bytes);
    }
    match declared_encoding(bytes)
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "" | "utf-8" | "utf8" => String::from_utf8(bytes.to_vec()).ok(),
        "iso-8859-1" | "latin1" => Some(bytes.iter().copied().map(char::from).collect()),
        "windows-1252" | "us-ascii" => calcvba_runtime::ansi::decode_codepage(bytes, 1252, false),
        _ => None,
    }
}

/// The `encoding` of a leading `<?xml ...?>` declaration.
fn declared_encoding(bytes: &[u8]) -> Option<String> {
    let declaration = bytes.strip_prefix(b"<?xml")?;
    let end = declaration.windows(2).position(|pair| pair == b"?>")?;
    let declaration = std::str::from_utf8(&declaration[..end]).ok()?;
    let (_, rest) = declaration.split_once("encoding")?;
    let rest = rest.trim_start().strip_prefix('=')?.trim_start();
    let quote = rest.chars().next().filter(|c| matches!(c, '\'' | '"'))?;
    let (value, _) = rest[1..].split_once(quote)?;
    Some(value.to_owned())
}

/// The query's steps, and whether it starts at the document. `None` for anything outside the
/// subset: child and descendant steps by name or `*`, `@name`, `@*`, `.`, `..`, and predicates
/// `[@a]`, `[@a='v']`, `[name]`, `[name='v']`.
fn parse_query(query: &str) -> Option<(bool, Vec<Step<'_>>)> {
    let (absolute, mut rest, mut descend) = if let Some(rest) = query.strip_prefix("//") {
        (true, rest, true)
    } else if let Some(rest) = query.strip_prefix('/') {
        (true, rest, false)
    } else if let Some(rest) = query.strip_prefix(".//") {
        (false, rest, true)
    } else {
        (false, query, false)
    };
    let mut steps = Vec::new();
    loop {
        let (text, next) = split_step(rest);
        steps.push(parse_step(text, descend)?);
        match next {
            None => return Some((absolute, steps)),
            Some(next) => {
                descend = next.starts_with('/');
                rest = next.strip_prefix('/').unwrap_or(next);
            }
        }
    }
}

/// The step before the next `/` outside brackets and quotes, and the text after that `/`.
fn split_step(text: &str) -> (&str, Option<&str>) {
    let mut depth = 0usize;
    let mut quote = None;
    for (index, c) in text.char_indices() {
        match (quote, c) {
            (Some(open), _) if c == open => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(c),
            (None, '[') => depth += 1,
            (None, ']') => depth = depth.saturating_sub(1),
            (None, '/') if depth == 0 => return (&text[..index], Some(&text[index + 1..])),
            _ => {}
        }
    }
    (text, None)
}

fn parse_step(text: &str, descend: bool) -> Option<Step<'_>> {
    let text = text.trim();
    let step = |axis, name| Step {
        descend,
        axis,
        name,
        predicates: Vec::new(),
    };
    match text {
        "." if !descend => return Some(step(Axis::SelfNode, "")),
        ".." if !descend => return Some(step(Axis::Parent, "")),
        _ => {}
    }
    if let Some(name) = text.strip_prefix('@') {
        return is_element_name(name).then(|| step(Axis::Attribute, name));
    }
    let (name, mut rest) = text.split_at(text.find('[').unwrap_or(text.len()));
    if !is_element_name(name) {
        return None;
    }
    let mut parsed = step(Axis::Child, name);
    while !rest.is_empty() {
        let inner = rest.strip_prefix('[')?;
        let end = inner.find(']')?;
        parsed
            .predicates
            .push(parse_predicate(inner[..end].trim())?);
        rest = inner[end + 1..].trim_start();
    }
    Some(parsed)
}

fn parse_predicate(text: &str) -> Option<Predicate<'_>> {
    let (subject, literal) = match text.split_once('=') {
        Some((subject, value)) => {
            let value = value.trim();
            let quote = value.chars().next().filter(|c| matches!(c, '\'' | '"'))?;
            let literal = value.strip_prefix(quote)?.strip_suffix(quote)?;
            if literal.contains(quote) {
                return None;
            }
            (subject.trim(), Some(literal.to_owned()))
        }
        None => (text, None),
    };
    let attribute = subject.strip_prefix('@');
    let name = attribute.unwrap_or(subject);
    if name == "*" || !is_element_name(name) {
        return None;
    }
    Some(match (attribute.is_some(), literal) {
        (true, None) => Predicate::HasAttribute(name),
        (true, Some(value)) => Predicate::AttributeEquals(name, value),
        (false, None) => Predicate::HasChild(name),
        (false, Some(value)) => Predicate::ChildEquals(name, value),
    })
}

fn evaluate(source: &XmlSource, context: usize, steps: &[Step<'_>]) -> Vec<Target> {
    let mut current = vec![Target::Node(context)];
    for step in steps {
        let mut next = Vec::new();
        for target in &current {
            let Target::Node(node) = *target else {
                continue;
            };
            let mut bases = vec![node];
            if step.descend {
                bases.extend(source.descendants_named(node, "*"));
            }
            for base in bases {
                let entry = &source.nodes[base];
                match step.axis {
                    Axis::Child => next.extend(
                        entry
                            .children
                            .iter()
                            .filter(|&&child| source.matches_name(child, step.name))
                            .map(|&child| Target::Node(child)),
                    ),
                    Axis::Attribute => next.extend(
                        entry
                            .attributes
                            .iter()
                            .enumerate()
                            .filter(|(_, (name, _))| step.name == "*" || name == step.name)
                            .map(|(index, _)| Target::Attribute(base, index)),
                    ),
                    Axis::SelfNode => next.push(Target::Node(base)),
                    Axis::Parent => next.extend(entry.parent.map(Target::Node)),
                }
            }
        }
        next.retain(|target| {
            step.predicates
                .iter()
                .all(|predicate| holds(source, predicate, *target))
        });
        // One step reaches nodes or attributes, never both, so this is document order.
        next.sort_unstable();
        next.dedup();
        current = next;
    }
    current
}

fn holds(source: &XmlSource, predicate: &Predicate<'_>, target: Target) -> bool {
    let Target::Node(index) = target else {
        return false;
    };
    let node = &source.nodes[index];
    let attribute = |name: &str| node.attributes.iter().find(|(qname, _)| qname == name);
    let mut children = node.children.iter().copied();
    match predicate {
        Predicate::HasAttribute(name) => attribute(name).is_some(),
        Predicate::AttributeEquals(name, value) => {
            attribute(name).is_some_and(|(_, found)| found == value)
        }
        Predicate::HasChild(name) => children.any(|child| source.matches_name(child, name)),
        Predicate::ChildEquals(name, value) => children
            .any(|child| source.matches_name(child, name) && source.string_value(child) == *value),
    }
}

fn is_element_name(name: &str) -> bool {
    name == "*" || {
        let mut chars = name.chars();
        chars.next().is_some_and(|c| c == '_' || c.is_alphabetic())
            && chars.all(|c| matches!(c, '_' | '-' | '.') || c.is_alphanumeric())
    }
}
