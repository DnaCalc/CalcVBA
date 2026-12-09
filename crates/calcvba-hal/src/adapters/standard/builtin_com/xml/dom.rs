//! The tree of a portable DOMDocument: an arena of nodes, node 0 the document.

use std::{cell::RefCell, collections::HashMap, rc::Rc};

/// The node types, numbered as `nodeType` gives them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Element = 1,
    Attribute = 2,
    Text = 3,
    CData = 4,
    Instruction = 7,
    Comment = 8,
    Document = 9,
    DocumentType = 10,
    Fragment = 11,
}

impl Kind {
    /// `nodeTypeString`.
    pub fn type_string(self) -> &'static str {
        match self {
            Self::Element => "element",
            Self::Attribute => "attribute",
            Self::Text => "text",
            Self::CData => "cdatasection",
            Self::Instruction => "processinginstruction",
            Self::Comment => "comment",
            Self::Document => "document",
            Self::DocumentType => "documenttype",
            Self::Fragment => "documentfragment",
        }
    }

    /// Whether a node of this kind may hold `child` as a child.
    fn holds(self, child: Self) -> bool {
        match self {
            Self::Document => matches!(
                child,
                Self::Element | Self::Instruction | Self::Comment | Self::DocumentType
            ),
            Self::Element | Self::Fragment => matches!(
                child,
                Self::Element | Self::Text | Self::CData | Self::Instruction | Self::Comment
            ),
            Self::Attribute => child == Self::Text,
            _ => false,
        }
    }
}

#[derive(Clone)]
pub(super) struct Node {
    pub kind: Kind,
    /// An element's or attribute's name with its prefix, or an instruction's target.
    pub name: String,
    /// The namespace URI, empty for none.
    pub namespace: String,
    /// The data of a text, CDATA, comment or instruction node. An attribute's value is in its
    /// text children.
    pub value: String,
    /// The parent, or the element an attribute is on.
    pub parent: Option<usize>,
    pub children: Vec<usize>,
    /// An element's attributes, or the XML declaration's.
    pub attributes: Vec<usize>,
    /// Parsing left out white space before the first child, or after this node: `xml` shows a
    /// line break there and `text` a space (Excel, portable-host-shm1 xml1 and xml2).
    pub space_start: bool,
    pub space_after: bool,
    /// The element was written with an end tag: `xml` keeps `<f></f>` apart from `<f/>`
    /// (xml3).
    pub end_tag: bool,
    /// The node this one became when it was put into another document's tree.
    pub moved: Option<(Rc<Dom>, usize)>,
}

impl Node {
    pub fn new(kind: Kind, name: &str, value: &str) -> Self {
        Self {
            kind,
            name: name.to_owned(),
            namespace: String::new(),
            value: value.to_owned(),
            parent: None,
            children: Vec::new(),
            attributes: Vec::new(),
            space_start: false,
            space_after: false,
            end_tag: false,
            moved: None,
        }
    }

    pub fn document() -> Self {
        Self::new(Kind::Document, "", "")
    }

    pub fn is_text(&self) -> bool {
        matches!(self.kind, Kind::Text | Kind::CData)
    }

    /// Whether an attribute declares a namespace.
    pub fn is_declaration(&self) -> bool {
        self.name == "xmlns" || self.name.starts_with("xmlns:")
    }
}

/// What a failed load left in `parseError`; all zero and empty after a good one.
#[derive(Default)]
pub(super) struct ParseError {
    /// The load failed for a reason whose code Excel has not been asked for.
    pub unknown: bool,
    pub code: i32,
    pub reason: String,
    pub line: i32,
    pub line_position: i32,
    pub file_position: i32,
    pub source_text: Vec<u16>,
    pub url: String,
}

/// The document's properties.
#[derive(Clone)]
pub(super) struct Settings {
    pub asynchronous: bool,
    pub validate_on_parse: bool,
    pub resolve_externals: bool,
    pub preserve_white_space: bool,
    pub prohibit_dtd: bool,
    /// The `MaxElementDepth` property: 0 for any.
    pub max_element_depth: usize,
    /// `SelectionLanguage` is XPath, not XSLPattern.
    pub xpath: bool,
    /// `SelectionNamespaces` as set, and the prefixes it declares.
    pub namespaces_text: String,
    pub namespaces: Vec<(String, String)>,
    pub url: String,
}

pub(super) struct Dom {
    /// MSXML 6.0; 3.0 otherwise.
    pub six: bool,
    pub nodes: RefCell<Vec<Node>>,
    /// The object identity of each node code has seen, so that two references to it are `Is`.
    pub identities: RefCell<HashMap<usize, i32>>,
    pub settings: RefCell<Settings>,
    pub error: RefCell<Rc<ParseError>>,
}

impl Dom {
    pub fn new(six: bool) -> Self {
        Self {
            six,
            nodes: RefCell::new(vec![Node::document()]),
            identities: RefCell::default(),
            settings: RefCell::new(Settings {
                asynchronous: true,
                validate_on_parse: true,
                resolve_externals: !six,
                preserve_white_space: false,
                // Excel, portable-host-cpa1 c6a.
                prohibit_dtd: six,
                max_element_depth: if six { 256 } else { 0 },
                xpath: six,
                namespaces_text: String::new(),
                namespaces: Vec::new(),
                url: String::new(),
            }),
            error: RefCell::default(),
        }
    }

    /// Adds a node outside the tree.
    pub fn add(&self, node: Node) -> usize {
        let mut nodes = self.nodes.borrow_mut();
        nodes.push(node);
        nodes.len() - 1
    }

    /// Makes a parsed tree the document's. Nodes code still holds (`others`) keep the old
    /// tree's nodes, out of the document.
    pub fn install(&self, parsed: Vec<Node>, others: bool) {
        let mut nodes = self.nodes.borrow_mut();
        if !others {
            *nodes = parsed;
            self.identities.borrow_mut().retain(|&id, _| id == 0);
            return;
        }
        for old in std::mem::take(&mut nodes[0].children) {
            nodes[old].parent = None;
        }
        let offset = nodes.len() - 1;
        let shift = |id: usize| if id == 0 { 0 } else { id + offset };
        for (index, mut node) in parsed.into_iter().enumerate() {
            node.children.iter_mut().for_each(|id| *id = shift(*id));
            node.attributes.iter_mut().for_each(|id| *id = shift(*id));
            node.parent = node.parent.map(shift);
            if index == 0 {
                nodes[0].children = node.children;
            } else {
                nodes.push(node);
            }
        }
    }
}

/// The part of a name after its prefix.
pub(super) fn local_name(name: &str) -> &str {
    name.split_once(':').map_or(name, |(_, local)| local)
}

pub(super) fn prefix(name: &str) -> &str {
    name.split_once(':').map_or("", |(prefix, _)| prefix)
}

/// XML white space.
pub(super) fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\n')
}

/// Text as the tree holds it: a line ends with a line feed alone.
pub(super) fn line_feeds(text: &str) -> String {
    text.replace("\r\n", "\n")
}

pub(super) fn attribute(nodes: &[Node], element: usize, name: &str) -> Option<usize> {
    nodes[element]
        .attributes
        .iter()
        .copied()
        .find(|&id| nodes[id].name == name)
}

/// The data of a node, or an attribute's value.
pub(super) fn value(nodes: &[Node], id: usize) -> String {
    let node = &nodes[id];
    if node.kind == Kind::Attribute {
        return node
            .children
            .iter()
            .map(|&child| nodes[child].value.as_str())
            .collect();
    }
    node.value.clone()
}

/// Sets a node's data, or an attribute's value.
pub(super) fn set_value(nodes: &mut Vec<Node>, id: usize, text: &str) {
    if nodes[id].kind == Kind::Attribute {
        set_only_text(nodes, id, text);
    } else {
        nodes[id].value = text.to_owned();
    }
}

/// Makes one text node `text` all that `id` holds.
pub(super) fn set_only_text(nodes: &mut Vec<Node>, id: usize, text: &str) {
    for child in std::mem::take(&mut nodes[id].children) {
        nodes[child].parent = None;
    }
    nodes[id].space_start = false;
    let mut node = Node::new(Kind::Text, "", text);
    node.parent = Some(id);
    nodes.push(node);
    let child = nodes.len() - 1;
    nodes[id].children.push(child);
}

/// A node's descendants in document order, without attributes.
pub(super) fn descendants(nodes: &[Node], id: usize) -> Vec<usize> {
    let mut found = Vec::new();
    let mut pending: Vec<usize> = nodes[id].children.iter().rev().copied().collect();
    while let Some(next) = pending.pop() {
        found.push(next);
        pending.extend(nodes[next].children.iter().rev());
    }
    found
}

/// The XPath string value.
pub(super) fn string_value(nodes: &[Node], id: usize) -> String {
    match nodes[id].kind {
        Kind::Element | Kind::Document | Kind::Fragment => descendants(nodes, id)
            .into_iter()
            .filter(|&child| nodes[child].is_text())
            .map(|child| nodes[child].value.as_str())
            .collect(),
        _ => value(nodes, id),
    }
}

/// `text`: what the node holds as text, a space for white space that parsing left out, and
/// none at the ends (Excel, xml1 and xml2) unless white space is preserved.
pub(super) fn text(nodes: &[Node], id: usize, preserve: bool) -> String {
    fn gather(nodes: &[Node], id: usize, text: &mut String) {
        if nodes[id].space_start {
            text.push(' ');
        }
        for &child in &nodes[id].children {
            let node = &nodes[child];
            if node.is_text() {
                text.push_str(&node.value);
            } else if node.kind == Kind::Element {
                gather(nodes, child, text);
            }
            if node.space_after {
                text.push(' ');
            }
        }
    }
    let mut text = String::new();
    match nodes[id].kind {
        Kind::Element | Kind::Document | Kind::Fragment => gather(nodes, id, &mut text),
        Kind::Text => text.push_str(&nodes[id].value),
        _ => return value(nodes, id),
    }
    if preserve {
        text
    } else {
        text.trim_matches(is_space).to_owned()
    }
}

pub(super) fn document_element(nodes: &[Node]) -> Option<usize> {
    nodes[0]
        .children
        .iter()
        .copied()
        .find(|&id| nodes[id].kind == Kind::Element)
}

/// The namespace `prefix` stands for at `element`.
pub(super) fn namespace_of_prefix(nodes: &[Node], element: usize, wanted: &str) -> String {
    let declaration = if wanted.is_empty() {
        "xmlns".to_owned()
    } else {
        format!("xmlns:{wanted}")
    };
    let mut at = Some(element);
    while let Some(id) = at {
        if let Some(found) = attribute(nodes, id, &declaration) {
            return value(nodes, found);
        }
        let node = &nodes[id];
        if node.kind == Kind::Element && !wanted.is_empty() && prefix(&node.name) == wanted {
            return node.namespace.clone();
        }
        at = node.parent;
    }
    String::new()
}

/// Takes a node out of its parent.
pub(super) fn detach(nodes: &mut [Node], id: usize) {
    if let Some(parent) = nodes[id].parent.take() {
        nodes[parent].children.retain(|&child| child != id);
        nodes[parent].attributes.retain(|&child| child != id);
    }
}

/// Joins the text nodes next to each other in an element and in what it holds.
pub(super) fn normalize(nodes: &mut [Node], id: usize) {
    let mut kept: Vec<usize> = Vec::new();
    for child in std::mem::take(&mut nodes[id].children) {
        if let Some(&last) = kept.last()
            && nodes[last].kind == Kind::Text
            && nodes[child].kind == Kind::Text
        {
            let text = nodes[child].value.clone();
            nodes[last].value.push_str(&text);
            nodes[last].space_after = nodes[child].space_after;
            nodes[child].parent = None;
            continue;
        }
        if nodes[child].kind == Kind::Element {
            normalize(nodes, child);
        }
        kept.push(child);
    }
    nodes[id].children = kept;
}

/// Copies a node, its attributes and with `deep` its children to the end of `target`, outside
/// any tree. An attribute's text comes with it. `copies` gets each node's old and new place.
pub(super) fn copy(
    source: &[Node],
    id: usize,
    deep: bool,
    target: &mut Vec<Node>,
    copies: &mut Vec<(usize, usize)>,
) -> usize {
    let mut node = source[id].clone();
    let children = std::mem::take(&mut node.children);
    let attributes = std::mem::take(&mut node.attributes);
    node.parent = None;
    let deep_here = deep || node.kind == Kind::Attribute;
    node.space_start &= deep_here;
    target.push(node);
    let new = target.len() - 1;
    copies.push((id, new));
    for attribute in attributes {
        let added = copy(source, attribute, true, target, copies);
        target[added].parent = Some(new);
        target[new].attributes.push(added);
    }
    if deep_here {
        for child in children {
            let added = copy(source, child, true, target, copies);
            target[added].parent = Some(new);
            target[new].children.push(added);
        }
    }
    new
}

/// Why the tree refuses a change.
pub(super) enum Refusal {
    /// A node of this kind cannot be a child there.
    Kind(Kind),
    /// The node to put in holds the place it would go to.
    UnderItself,
    NotAChild,
    SecondRoot,
}

/// A node as code holds it.
#[derive(Clone)]
pub(super) struct NodeRef {
    pub dom: Rc<Dom>,
    pub id: usize,
}

impl NodeRef {
    /// The node itself, where it has been moved to another document's tree.
    pub fn resolve(&self) -> Self {
        let mut node = self.clone();
        loop {
            let moved = node.dom.nodes.borrow()[node.id].moved.clone();
            match moved {
                Some((dom, id)) => node = Self { dom, id },
                None => return node,
            }
        }
    }

    pub fn at(&self, id: usize) -> Self {
        Self {
            dom: Rc::clone(&self.dom),
            id,
        }
    }

    pub fn kind(&self) -> Kind {
        self.dom.nodes.borrow()[self.id].kind
    }

    pub fn is(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.dom, &other.dom) && self.id == other.id
    }

    /// Brings `node` into this node's document, out of whatever tree it is in.
    pub fn adopt(&self, node: &Self) -> usize {
        if Rc::ptr_eq(&self.dom, &node.dom) {
            detach(&mut self.dom.nodes.borrow_mut(), node.id);
            return node.id;
        }
        let mut copies = Vec::new();
        let mut old = node.dom.nodes.borrow_mut();
        detach(&mut old, node.id);
        let new = copy(
            &old,
            node.id,
            true,
            &mut self.dom.nodes.borrow_mut(),
            &mut copies,
        );
        let mut identities = node.dom.identities.borrow_mut();
        for (from, to) in copies {
            old[from].moved = Some((Rc::clone(&self.dom), to));
            if let Some(identity) = identities.remove(&from) {
                self.dom.identities.borrow_mut().insert(to, identity);
            }
        }
        new
    }

    /// Puts `child` in front of `before`, or last. A fragment's children go in its place.
    pub fn insert(&self, child: &Self, before: Option<&Self>) -> Result<(), Refusal> {
        if let Some(before) = before
            && (!Rc::ptr_eq(&self.dom, &before.dom)
                || self.dom.nodes.borrow()[before.id].parent != Some(self.id)
                || before.kind() == Kind::Attribute)
        {
            return Err(Refusal::NotAChild);
        }
        let parts = if child.kind() == Kind::Fragment {
            let children = child.dom.nodes.borrow()[child.id].children.clone();
            children.into_iter().map(|id| child.at(id)).collect()
        } else {
            vec![child.clone()]
        };
        {
            let nodes = self.dom.nodes.borrow();
            let kind = nodes[self.id].kind;
            for part in &parts {
                let same_tree = Rc::ptr_eq(&self.dom, &part.dom);
                let mut up = Some(self.id);
                while let Some(id) = up {
                    if same_tree && id == part.id {
                        return Err(Refusal::UnderItself);
                    }
                    up = nodes[id].parent;
                }
                let part_kind = part.kind();
                if !kind.holds(part_kind) {
                    return Err(Refusal::Kind(part_kind));
                }
                let is_root = |id: usize| nodes[id].kind == Kind::Element;
                if kind == Kind::Document
                    && part_kind == Kind::Element
                    && nodes[self.id]
                        .children
                        .iter()
                        .any(|&id| is_root(id) && !(same_tree && id == part.id))
                {
                    return Err(Refusal::SecondRoot);
                }
            }
        }
        for part in &parts {
            if before.is_some_and(|before| before.is(part)) {
                continue;
            }
            let id = self.adopt(part);
            let mut nodes = self.dom.nodes.borrow_mut();
            nodes[id].parent = Some(self.id);
            let children = &mut nodes[self.id].children;
            let at = before
                .and_then(|before| children.iter().position(|&child| child == before.id))
                .unwrap_or(children.len());
            children.insert(at, id);
        }
        Ok(())
    }

    /// Takes `child` out of this node.
    pub fn remove(&self, child: &Self) -> Result<(), Refusal> {
        let mut nodes = self.dom.nodes.borrow_mut();
        if !Rc::ptr_eq(&self.dom, &child.dom) || !nodes[self.id].children.contains(&child.id) {
            return Err(Refusal::NotAChild);
        }
        detach(&mut nodes, child.id);
        Ok(())
    }
}
