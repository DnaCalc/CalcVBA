use std::{cell::RefCell, collections::HashMap, rc::Rc};

use calcvba_com::DynamicCallArg;
use calcvba_runtime::{Variant, variant_to_vba_string};
use roxmltree::{Attribute, Document, Node, NodeId};

use super::{BuiltinObject, StandardHostServices, argument, fault};
use crate::{HalResult, model::CapabilityId};

struct XmlSource {
    text: String,
    identities: RefCell<HashMap<Target, i32>>,
}

/// An element, or one of an element's attributes (by its index on the element).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Target {
    Node(NodeId),
    Attribute(NodeId, usize),
}

pub(in crate::adapters::standard) struct XmlElement {
    source: Rc<XmlSource>,
    target: Target,
    pub name: String,
    pub text: String,
}

/// A node a query reached: a node of the parsed document, or an element's attribute.
#[derive(Clone, Copy)]
enum Item<'a, 'input> {
    Node(Node<'a, 'input>),
    Attribute(Node<'a, 'input>, usize),
}

impl Item<'_, '_> {
    /// Document order: a node before its attributes, attributes in their order. The document
    /// node and its root element can share a start, so the kind breaks the tie.
    fn order(&self) -> (usize, usize) {
        match self {
            Item::Node(node) => (node.range().start, usize::from(!node.is_root())),
            Item::Attribute(node, index) => (node.range().start, index + 2),
        }
    }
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

impl XmlElement {
    pub fn parse(xml: &str) -> Option<Self> {
        let document = Document::parse(xml).ok()?;
        let source = Rc::new(XmlSource {
            text: xml.to_owned(),
            identities: RefCell::default(),
        });
        Some(Self::from_node(&source, document.root_element()))
    }

    pub fn is_attribute(&self) -> bool {
        matches!(self.target, Target::Attribute(..))
    }

    fn from_node(source: &Rc<XmlSource>, node: Node<'_, '_>) -> Self {
        let name = source.text[node.range().start + 1..]
            .split([' ', '\t', '\r', '\n', '/', '>'])
            .next()
            .unwrap_or_default()
            .to_owned();
        let text: String = node
            .descendants()
            .filter(Node::is_text)
            .filter_map(|node| node.text())
            .collect();
        Self {
            source: source.clone(),
            target: Target::Node(node.id()),
            name,
            text: text.trim_matches([' ', '\t', '\r', '\n']).to_owned(),
        }
    }

    fn from_attribute(source: &Rc<XmlSource>, owner: Node<'_, '_>, index: usize) -> Option<Self> {
        let attribute = owner.attributes().nth(index)?;
        Some(Self {
            source: source.clone(),
            target: Target::Attribute(owner.id(), index),
            name: qualified_name(&source.text, &attribute).to_owned(),
            text: attribute.value().to_owned(),
        })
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

    /// `selectSingleNode` (the first match or Nothing) and `selectNodes` (every match, in
    /// document order; "if no nodes are selected, returns an empty collection").
    pub fn select(
        &self,
        host: &StandardHostServices,
        args: &[DynamicCallArg],
        document_scope: bool,
        all: bool,
    ) -> HalResult<Variant> {
        let query = variant_to_vba_string(argument(host, args, "queryString")?)
            .map_err(|_| fault(host, 13))?;
        let query = query.as_str();
        let (absolute, steps) = parse_query(&query).ok_or_else(|| fault(host, 438))?;
        let parsed = Document::parse(&self.source.text).map_err(|_| fault(host, 438))?;
        let root = parsed.root();
        let context = match self.target {
            _ if document_scope || absolute => root,
            Target::Node(id) => parsed.get_node(id).ok_or_else(|| fault(host, 438))?,
            Target::Attribute(..) => return Err(fault(host, 438)),
        };
        let found = evaluate(&self.source.text, context, &steps);
        if !all {
            return found.first().map_or_else(
                || Ok(Variant::nothing()),
                |&item| self.retain_item(host, item),
            );
        }
        let items = found
            .into_iter()
            .map(|item| self.retain_item(host, item))
            .collect::<HalResult<Vec<_>>>()?;
        BuiltinObject::NodeList {
            items,
            cursor: RefCell::default(),
        }
        .retain(host)
    }

    fn retain_item(&self, host: &StandardHostServices, item: Item<'_, '_>) -> HalResult<Variant> {
        let node = match item {
            Item::Node(node) if node.is_element() => Self::from_node(&self.source, node),
            Item::Attribute(owner, index) => {
                Self::from_attribute(&self.source, owner, index).ok_or_else(|| fault(host, 438))?
            }
            // The document node and text nodes have no portable object yet.
            Item::Node(_) => return Err(fault(host, 438)),
        };
        BuiltinObject::Element(node).retain(host)
    }

    /// `getAttribute(name)`: the value, or Null when the element has no such attribute.
    pub fn get_attribute(
        &self,
        host: &StandardHostServices,
        args: &[DynamicCallArg],
    ) -> HalResult<Variant> {
        let name =
            variant_to_vba_string(argument(host, args, "name")?).map_err(|_| fault(host, 13))?;
        let name = name.as_str();
        let Target::Node(id) = self.target else {
            return Err(fault(host, 438));
        };
        let parsed = Document::parse(&self.source.text).map_err(|_| fault(host, 438))?;
        let element = parsed.get_node(id).ok_or_else(|| fault(host, 438))?;
        Ok(element
            .attributes()
            .find(|attribute| qualified_name(&self.source.text, attribute) == name.as_str())
            .map_or_else(Variant::null, |attribute| {
                Variant::from_string(attribute.value())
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
    let path = if lower.starts_with("file:///") {
        &text["file:///".len()..]
    } else {
        text.as_str()
    };
    let path = super::com_file_path(host, Some(&Variant::from_string(path)), OPERATION, false)?;
    Ok(std::fs::read(path).ok().and_then(|bytes| decode(&bytes)))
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

/// An attribute's name as written, with any prefix.
fn qualified_name<'t>(text: &'t str, attribute: &Attribute<'_, '_>) -> &'t str {
    &text[attribute.range_qname()]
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

fn evaluate<'a, 'input>(
    text: &str,
    context: Node<'a, 'input>,
    steps: &[Step<'_>],
) -> Vec<Item<'a, 'input>> {
    let mut current = vec![Item::Node(context)];
    for step in steps {
        let mut next = Vec::new();
        for item in &current {
            let Item::Node(node) = *item else {
                continue;
            };
            let bases: Vec<Node<'a, 'input>> = if step.descend {
                node.descendants().collect()
            } else {
                vec![node]
            };
            for base in bases {
                match step.axis {
                    Axis::Child => next.extend(
                        base.children()
                            .filter(|&child| matches_name(child, step.name))
                            .map(Item::Node),
                    ),
                    Axis::Attribute => next.extend(
                        base.attributes()
                            .enumerate()
                            .filter(|(_, attribute)| {
                                step.name == "*" || qualified_name(text, attribute) == step.name
                            })
                            .map(|(index, _)| Item::Attribute(base, index)),
                    ),
                    Axis::SelfNode => next.push(Item::Node(base)),
                    Axis::Parent => next.extend(base.parent().map(Item::Node)),
                }
            }
        }
        next.retain(|item| {
            step.predicates
                .iter()
                .all(|predicate| holds(text, predicate, item))
        });
        next.sort_by_key(Item::order);
        next.dedup_by_key(|item| item.order());
        current = next;
    }
    current
}

fn holds(text: &str, predicate: &Predicate<'_>, item: &Item<'_, '_>) -> bool {
    let Item::Node(node) = *item else {
        return false;
    };
    let named = |attribute: &Attribute<'_, '_>, name: &str| qualified_name(text, attribute) == name;
    match predicate {
        Predicate::HasAttribute(name) => node.attributes().any(|a| named(&a, name)),
        Predicate::AttributeEquals(name, value) => node
            .attributes()
            .any(|a| named(&a, name) && a.value() == value),
        Predicate::HasChild(name) => node.children().any(|child| matches_name(child, name)),
        Predicate::ChildEquals(name, value) => node
            .children()
            .any(|child| matches_name(child, name) && string_value(child) == *value),
    }
}

/// XPath's string-value of an element: its descendant text, untrimmed.
fn string_value(node: Node<'_, '_>) -> String {
    node.descendants()
        .filter(Node::is_text)
        .filter_map(|node| node.text())
        .collect()
}

fn is_element_name(name: &str) -> bool {
    name == "*" || {
        let mut chars = name.chars();
        chars.next().is_some_and(|c| c == '_' || c.is_alphabetic())
            && chars.all(|c| matches!(c, '_' | '-' | '.') || c.is_alphanumeric())
    }
}

fn matches_name(node: Node<'_, '_>, name: &str) -> bool {
    node.is_element()
        && (name == "*" || node.tag_name().namespace().is_none() && node.tag_name().name() == name)
}
