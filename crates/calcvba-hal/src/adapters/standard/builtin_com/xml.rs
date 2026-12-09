//! The portable MSXML DOM: DOMDocument 3.0 and 6.0, their nodes, lists and parse errors.
//!
//! What Excel answered is in `conformance/excel-measurements/portable-host-shm1` (xml1, xml2,
//! xml3, xmlerr); member and argument names are the MSXML type library's.

mod dom;
mod file;
mod parse;
mod query;
mod typed;
mod write;

use std::{cell::Cell, rc::Rc};

use calcvba_com::DynamicCallArg;
use calcvba_runtime::{ObjectRefExt, VarType, Variant, coerce::coerce_to, variant_to_vba_string};

use super::{BuiltinObject, argument, byte_array, fault, ordered_arguments, text_stream::long_arg};
use crate::adapters::standard::StandardHostServices;
use crate::{HalError, HalResult, model::CapabilityId};
use dom::{Dom, Kind, Node, NodeRef, ParseError, Refusal, attribute, is_space, line_feeds};
use query::Source;
use typed::{Binary, DATA_TYPES};

const E_FAIL: i32 = -2_147_467_259;
const E_INVALIDARG: i32 = -2_147_024_809;

pub(in crate::adapters::standard) struct XmlObject(Object);

enum Object {
    Node(NodeRef),
    List {
        list: List,
        /// `nextNode`'s place.
        cursor: Cell<usize>,
    },
    ParseError {
        error: Rc<ParseError>,
        six: bool,
    },
}

enum List {
    /// `childNodes`, which follows the tree as it changes.
    Children(NodeRef),
    /// An element's `attributes`.
    Attributes(NodeRef),
    /// What a query selected.
    Selected(Vec<NodeRef>),
}

impl List {
    fn len(&self) -> usize {
        match self {
            Self::Children(node) => node.dom.nodes.borrow()[node.id].children.len(),
            Self::Attributes(node) => node.dom.nodes.borrow()[node.id].attributes.len(),
            Self::Selected(nodes) => nodes.len(),
        }
    }

    fn get(&self, index: usize) -> Option<NodeRef> {
        match self {
            Self::Children(node) => {
                let nodes = node.dom.nodes.borrow();
                nodes[node.id].children.get(index).map(|&id| node.at(id))
            }
            Self::Attributes(node) => {
                let nodes = node.dom.nodes.borrow();
                nodes[node.id].attributes.get(index).map(|&id| node.at(id))
            }
            Self::Selected(nodes) => nodes.get(index).cloned(),
        }
    }
}

/// A member or input Excel has not been asked about.
fn refused(host: &StandardHostServices, operation: &'static str) -> HalError {
    host.unsupported(CapabilityId::ComActivationDispatch, operation)
}

fn text_of(host: &StandardHostServices, value: &Variant) -> HalResult<String> {
    let text = variant_to_vba_string(value).map_err(|_| fault(host, 13))?;
    Ok(String::from_utf16_lossy(text.payload_units()))
}

fn required<'v>(host: &StandardHostServices, value: Option<&'v Variant>) -> HalResult<&'v Variant> {
    value.ok_or_else(|| fault(host, 449))
}

fn flag(host: &StandardHostServices, value: &Variant) -> HalResult<bool> {
    coerce_to(value, VarType::Boolean)
        .ok()
        .and_then(|value| value.as_bool())
        .ok_or_else(|| fault(host, 13))
}

/// The text of an argument the type library gives as a Variant: a Boolean is its number (Excel,
/// portable-host-cpa1 c6b).
fn value_text(host: &StandardHostServices, value: &Variant) -> HalResult<String> {
    match value.as_bool() {
        Some(flag) if value.vtype() == VarType::Boolean => Ok(if flag { "-1" } else { "0" }.into()),
        _ => text_of(host, value),
    }
}

/// A node passed as an argument.
fn node_of(host: &StandardHostServices, value: &Variant) -> HalResult<NodeRef> {
    if value.vtype() == VarType::Object && value.as_object_ref().is_none() {
        return Err(fault(host, 5));
    }
    let object = value
        .as_object_ref()
        .and_then(|object| object.local_state::<BuiltinObject>())
        .ok_or_else(|| fault(host, 13))?;
    match &*object {
        BuiltinObject::Xml(XmlObject(Object::Node(node))) => Ok(node.resolve()),
        _ => Err(fault(host, 13)),
    }
}

fn give(host: &StandardHostServices, object: Object) -> HalResult<Variant> {
    BuiltinObject::Xml(XmlObject(object)).retain(host)
}

/// The node, or Nothing.
fn give_node(host: &StandardHostServices, node: Option<NodeRef>) -> HalResult<Variant> {
    node.map_or_else(
        || Ok(Variant::nothing()),
        |node| give(host, Object::Node(node)),
    )
}

fn give_list(host: &StandardHostServices, list: List) -> HalResult<Variant> {
    give(
        host,
        Object::List {
            list,
            cursor: Cell::new(0),
        },
    )
}

impl XmlObject {
    pub fn document(six: bool) -> Self {
        Self(Object::Node(NodeRef {
            dom: Rc::new(Dom::new(six)),
            id: 0,
        }))
    }

    pub fn name(&self) -> &'static str {
        match &self.0 {
            Object::Node(node) => match (node.kind(), node.dom.six) {
                (Kind::Element, _) => "IXMLDOMElement",
                (Kind::Attribute, _) => "IXMLDOMAttribute",
                (Kind::Text, _) => "IXMLDOMText",
                (Kind::CData, _) => "IXMLDOMCDATASection",
                (Kind::Instruction, _) => "IXMLDOMProcessingInstruction",
                (Kind::Comment, _) => "IXMLDOMComment",
                (Kind::Document, false) => "DOMDocument",
                (Kind::Document, true) => "DOMDocument60",
                (Kind::DocumentType, _) => "IXMLDOMDocumentType",
                (Kind::Fragment, _) => "IXMLDOMDocumentFragment",
            },
            Object::List { list, .. } => match list {
                List::Children(_) => "IXMLDOMNodeList",
                List::Attributes(_) => "IXMLDOMNamedNodeMap",
                List::Selected(_) => "IXMLDOMSelection",
            },
            Object::ParseError { six: false, .. } => "IXMLDOMParseError",
            Object::ParseError { six: true, .. } => "IXMLDOMParseError2",
        }
    }

    /// The member the type library gives DISPID 0.
    pub fn default_member(&self) -> Option<&'static str> {
        match &self.0 {
            Object::Node(_) => None,
            Object::List { .. } => Some("item"),
            Object::ParseError { .. } => Some("errorcode"),
        }
    }

    pub fn gives_collection(&self, member: &str) -> bool {
        matches!(self.0, Object::Node(_)) && matches!(member, "childnodes" | "attributes")
    }

    /// A node's identity: the same for each reference to it.
    pub fn identity(&self, host: &StandardHostServices) -> HalResult<Option<i32>> {
        let Object::Node(node) = &self.0 else {
            return Ok(None);
        };
        let mut identities = node.dom.identities.borrow_mut();
        if let Some(&identity) = identities.get(&node.id) {
            return Ok(Some(identity));
        }
        let identity = host
            .borrow_projection(CapabilityId::ComActivationDispatch, "create_object")?
            .allocate_handle();
        identities.insert(node.id, identity);
        Ok(Some(identity))
    }

    /// The items `For Each` visits.
    pub fn items(&self, host: &StandardHostServices) -> HalResult<Option<Vec<Variant>>> {
        let Object::List { list, .. } = &self.0 else {
            return Ok(None);
        };
        (0..list.len())
            .filter_map(|index| list.get(index))
            .map(|node| give_node(host, Some(node)))
            .collect::<HalResult<Vec<_>>>()
            .map(Some)
    }

    pub fn call(
        &self,
        host: &StandardHostServices,
        member: &str,
        put: bool,
        args: &[DynamicCallArg],
    ) -> HalResult<Variant> {
        match &self.0 {
            Object::Node(node) => {
                let node = node.resolve();
                if put {
                    return node.put(host, member, args);
                }
                if args.is_empty()
                    && let Some(value) = node.property(host, member)?
                {
                    return Ok(value);
                }
                node.method(host, member, args)
            }
            Object::List { list, cursor } if !put => list_member(host, list, cursor, member, args),
            Object::ParseError { error, .. } if !put && args.is_empty() => {
                parse_error_member(host, error, member)
            }
            _ => Err(fault(host, 438)),
        }
    }
}

fn parse_error_member(
    host: &StandardHostServices,
    error: &ParseError,
    member: &str,
) -> HalResult<Variant> {
    if error.unknown && member != "url" {
        return Err(refused(host, "xml_parse_error"));
    }
    Ok(match member {
        "errorcode" => Variant::from_i32(error.code),
        "reason" => Variant::from_string(error.reason.as_str()),
        "line" => Variant::from_i32(error.line),
        "linepos" => Variant::from_i32(error.line_position),
        "filepos" => Variant::from_i32(error.file_position),
        "srctext" => Variant::from_utf16_units(&error.source_text),
        "url" => Variant::from_string(error.url.as_str()),
        _ => return Err(fault(host, 438)),
    })
}

fn list_member(
    host: &StandardHostServices,
    list: &List,
    cursor: &Cell<usize>,
    member: &str,
    args: &[DynamicCallArg],
) -> HalResult<Variant> {
    match (member, args.is_empty()) {
        ("length", true) => {
            return Ok(Variant::from_i32(
                i32::try_from(list.len()).map_err(|_| fault(host, 6))?,
            ));
        }
        // "The first item is zero"; Nothing out of range (Excel, xml1).
        ("item", false) => {
            let index = long_arg(host, Some(argument(host, args, "index")?), 0)?;
            let node = usize::try_from(index)
                .ok()
                .and_then(|index| list.get(index));
            return give_node(host, node);
        }
        ("nextnode", true) => {
            let node = list.get(cursor.get());
            if node.is_some() {
                cursor.set(cursor.get() + 1);
            }
            return give_node(host, node);
        }
        ("reset", true) => {
            cursor.set(0);
            return Ok(Variant::empty());
        }
        _ => {}
    }
    let List::Attributes(element) = list else {
        return Err(fault(host, 438));
    };
    let find = |wanted: &dyn Fn(&Node) -> bool| {
        let nodes = element.dom.nodes.borrow();
        let found = nodes[element.id].attributes.iter().copied();
        let mut found = found.filter(|&id| wanted(&nodes[id]));
        found.next().map(|id| element.at(id))
    };
    match member {
        // The attribute of that name, or Nothing.
        "getnameditem" | "removenameditem" => {
            let name = text_of(host, argument(host, args, "name")?)?;
            let found = find(&|node| node.name == name);
            if let Some(found) = &found
                && member == "removenameditem"
            {
                dom::detach(&mut element.dom.nodes.borrow_mut(), found.id);
            }
            give_node(host, found)
        }
        "getqualifieditem" => {
            let [name, namespace] = ordered_arguments(host, args, ["baseName", "namespaceURI"])?;
            let name = text_of(host, required(host, name)?)?;
            let namespace = text_of(host, required(host, namespace)?)?;
            let found =
                find(&|node| dom::local_name(&node.name) == name && node.namespace == namespace);
            give_node(host, found)
        }
        "setnameditem" => {
            let node = node_of(host, argument(host, args, "newItem")?)?;
            element.set_attribute_node(host, &node)?;
            give_node(host, Some(element.at(element.adopted(&node))))
        }
        _ => Err(fault(host, 438)),
    }
}

/// Why MSXML will not make a node of this name (Excel, xml3).
fn check_name(host: &StandardHostServices, six: bool, kind: Kind, name: &str) -> HalResult<()> {
    let text = if name.is_empty() {
        format!(
            "To create nodes of type '{}', a valid name must be specified.\r\n",
            kind.type_string().to_uppercase()
        )
    } else {
        let bad = name.char_indices().find(|&(at, c)| {
            if at == 0 {
                !parse::is_name_start(c)
            } else {
                !parse::is_name_char(c)
            }
        });
        let Some((at, c)) = bad else {
            return Ok(());
        };
        let verb = if at == 0 { "begin with" } else { "contain" };
        let (before, after) = (&name[..at], &name[at + c.len_utf8()..]);
        format!("This name may not {verb} the '{c}' character:\r\n\r\n{before}-->{c}<--{after}\r\n")
    };
    Err(file::error(host, six, E_FAIL, &text))
}

impl NodeRef {
    fn preserve(&self) -> bool {
        self.dom.settings.borrow().preserve_white_space
    }

    fn style(&self, encoding: bool) -> write::Style {
        write::Style {
            lines: !(self.dom.six && self.preserve()),
            six: self.dom.six,
            encoding,
        }
    }

    fn xml(&self) -> String {
        write::xml(&self.dom.nodes.borrow(), self.id, self.style(false))
    }

    /// Where `node` is in this node's document.
    fn adopted(&self, node: &Self) -> usize {
        node.resolve().id
    }

    fn refusal(&self, host: &StandardHostServices, refusal: &Refusal) -> HalError {
        let six = self.dom.six;
        let node = if six { "node" } else { "Node" };
        let (number, text) = match refusal {
            Refusal::Kind(kind) => (
                if six { E_INVALIDARG } else { E_FAIL },
                format!(
                    "This operation can not be performed with a {node} of type {}.\r\n",
                    kind.type_string().to_uppercase()
                ),
            ),
            Refusal::UnderItself => (
                E_FAIL,
                format!("Inserting a {node} or its ancestor under itself is not allowed.\r\n"),
            ),
            Refusal::NotAChild => (
                E_INVALIDARG,
                format!("The parameter {node} is not a child of this {node}.\r\n"),
            ),
            Refusal::SecondRoot => (
                E_FAIL,
                "Only one top level element is allowed in an XML document.\r\n".into(),
            ),
        };
        file::error(host, six, number, &text)
    }

    fn insert_child(
        &self,
        host: &StandardHostServices,
        child: &Self,
        before: Option<&Self>,
    ) -> HalResult<()> {
        self.insert(child, before)
            .map_err(|refusal| self.refusal(host, &refusal))
    }

    /// A property, or a method without arguments.
    fn property(&self, host: &StandardHostServices, member: &str) -> HalResult<Option<Variant>> {
        let kind = self.kind();
        if kind == Kind::Document
            && let Some(value) = self.document_property(host, member)?
        {
            return Ok(Some(value));
        }
        let nodes = self.dom.nodes.borrow();
        let node = &nodes[self.id];
        let string = |text: &str| Variant::from_string(text);
        let has_data = matches!(
            kind,
            Kind::Text | Kind::CData | Kind::Comment | Kind::Instruction
        );
        let related = |id: Option<usize>| give_node(host, id.map(|id| self.at(id)));
        let sibling = |offset: isize| -> Option<usize> {
            let parent = node.parent.filter(|_| kind != Kind::Attribute)?;
            let all = &nodes[parent].children;
            let at = all.iter().position(|&id| id == self.id)?;
            all.get(at.checked_add_signed(offset)?).copied()
        };
        let name = match kind {
            Kind::Text => "#text",
            Kind::CData => "#cdata-section",
            Kind::Comment => "#comment",
            Kind::Document => "#document",
            Kind::Fragment => "#document-fragment",
            _ => node.name.as_str(),
        };
        Ok(Some(match member {
            "nodename" => string(name),
            "tagname" if kind == Kind::Element => string(name),
            "name" if matches!(kind, Kind::Attribute | Kind::DocumentType) => string(name),
            "target" if kind == Kind::Instruction => string(name),
            "nodetype" => Variant::from_i32(kind as i32),
            "nodetypestring" => string(kind.type_string()),
            "nodevalue" if kind == Kind::Attribute || has_data => {
                string(&dom::value(&nodes, self.id))
            }
            "nodevalue" => Variant::null(),
            "value" if kind == Kind::Attribute => string(&dom::value(&nodes, self.id)),
            "data" if has_data => string(&node.value),
            "length" if has_data && kind != Kind::Instruction => {
                let length = node.value.encode_utf16().count();
                Variant::from_i32(i32::try_from(length).map_err(|_| fault(host, 6))?)
            }
            "text" => string(&dom::text(&nodes, self.id, self.preserve())),
            "xml" => string(&write::xml(&nodes, self.id, self.style(false))),
            // "Attribute, Document, DocumentFragment, Entity, and Notation nodes return Null".
            "parentnode" if kind == Kind::Attribute => Variant::nothing(),
            "parentnode" => related(node.parent)?,
            "ownerdocument" if kind == Kind::Document => Variant::nothing(),
            "ownerdocument" => related(Some(0))?,
            "childnodes" => give_list(host, List::Children(self.clone()))?,
            "haschildnodes" => Variant::from_bool(!node.children.is_empty()),
            "firstchild" => related(node.children.first().copied())?,
            "lastchild" => related(node.children.last().copied())?,
            "nextsibling" => related(sibling(1))?,
            "previoussibling" => related(sibling(-1))?,
            "attributes" => {
                if kind == Kind::Element || (kind == Kind::Instruction && node.name == "xml") {
                    give_list(host, List::Attributes(self.clone()))?
                } else {
                    Variant::nothing()
                }
            }
            "namespaceuri" => string(&node.namespace),
            "prefix" => string(dom::prefix(&node.name)),
            "basename" => string(dom::local_name(&node.name)),
            "specified" | "parsed" => Variant::from_bool(true),
            "definition" => Variant::nothing(),
            "datatype" => {
                data_type(&nodes, self.id).map_or_else(Variant::null, |name| string(&name))
            }
            "nodetypedvalue" => return self.typed_value(host).map(Some),
            _ => return Ok(None),
        }))
    }

    fn document_property(
        &self,
        host: &StandardHostServices,
        member: &str,
    ) -> HalResult<Option<Variant>> {
        let settings = self.dom.settings.borrow();
        Ok(Some(match member {
            "documentelement" => {
                let root = dom::document_element(&self.dom.nodes.borrow());
                give_node(host, root.map(|id| self.at(id)))?
            }
            "doctype" => {
                let nodes = self.dom.nodes.borrow();
                let children = nodes[0].children.iter().copied();
                let mut types = children.filter(|&id| nodes[id].kind == Kind::DocumentType);
                give_node(host, types.next().map(|id| self.at(id)))?
            }
            "parseerror" => give(
                host,
                Object::ParseError {
                    error: Rc::clone(&self.dom.error.borrow()),
                    six: self.dom.six,
                },
            )?,
            "async" => Variant::from_bool(settings.asynchronous),
            "validateonparse" => Variant::from_bool(settings.validate_on_parse),
            "resolveexternals" => Variant::from_bool(settings.resolve_externals),
            "preservewhitespace" => Variant::from_bool(settings.preserve_white_space),
            // Every load is complete when it returns.
            "readystate" => Variant::from_i32(4),
            "url" => Variant::from_string(settings.url.as_str()),
            "abort" => Variant::empty(),
            "createdocumentfragment" => self.create(host, Node::new(Kind::Fragment, "", ""))?,
            _ => return Ok(None),
        }))
    }

    fn put(
        &self,
        host: &StandardHostServices,
        member: &str,
        args: &[DynamicCallArg],
    ) -> HalResult<Variant> {
        let value = argument(host, args, "")?;
        let kind = self.kind();
        let has_data = matches!(
            kind,
            Kind::Attribute | Kind::Text | Kind::CData | Kind::Comment | Kind::Instruction
        );
        if kind == Kind::Document {
            let settings = || self.dom.settings.borrow_mut();
            match member {
                "async" => settings().asynchronous = flag(host, value)?,
                "validateonparse" => settings().validate_on_parse = flag(host, value)?,
                "resolveexternals" => settings().resolve_externals = flag(host, value)?,
                "preservewhitespace" => settings().preserve_white_space = flag(host, value)?,
                "documentelement" => {
                    let new = node_of(host, value)?;
                    let old = dom::document_element(&self.dom.nodes.borrow());
                    let old = old.map(|id| self.at(id)).filter(|old| !old.is(&new));
                    if let Some(old) = &old {
                        self.remove(old)
                            .map_err(|refusal| self.refusal(host, &refusal))?;
                    }
                    self.insert_child(host, &new, None)?;
                }
                "text" | "nodevalue" => return Err(self.refusal(host, &Refusal::Kind(kind))),
                _ => return Err(refused(host, "xml_property")),
            }
            return Ok(Variant::empty());
        }
        match member {
            "text" if kind == Kind::Element => {
                let text = line_feeds(&text_of(host, value)?);
                dom::set_only_text(&mut self.dom.nodes.borrow_mut(), self.id, &text);
            }
            "text" if has_data => self.set_data(&text_of(host, value)?),
            "nodevalue" if has_data => self.set_data(&value_text(host, value)?),
            "nodevalue" => return Err(self.refusal(host, &Refusal::Kind(kind))),
            "value" if kind == Kind::Attribute => self.set_data(&value_text(host, value)?),
            "data" if has_data && kind != Kind::Attribute => {
                self.set_data(&text_of(host, value)?);
            }
            "datatype" if kind == Kind::Element => {
                let name = text_of(host, value)?;
                self.set_data_type(host, &name)?;
            }
            "nodetypedvalue" if kind == Kind::Element => self.set_typed_value(host, value)?,
            "nodetypedvalue" if has_data => self.set_data(&text_of(host, value)?),
            _ => return Err(refused(host, "xml_property")),
        }
        Ok(Variant::empty())
    }

    fn set_data(&self, text: &str) {
        dom::set_value(&mut self.dom.nodes.borrow_mut(), self.id, &line_feeds(text));
    }

    fn typed_value(&self, host: &StandardHostServices) -> HalResult<Variant> {
        let nodes = self.dom.nodes.borrow();
        if matches!(
            nodes[self.id].kind,
            Kind::Document | Kind::Fragment | Kind::DocumentType
        ) {
            return Err(refused(host, "xml_typed_value"));
        }
        let text = dom::string_value(&nodes, self.id);
        let Some(name) = data_type(&nodes, self.id) else {
            return Ok(Variant::from_string(text.as_str()));
        };
        let Some(binary) = Binary::named(&name) else {
            if name == "string" {
                return Ok(Variant::from_string(text.as_str()));
            }
            return Err(refused(host, "xml_typed_value"));
        };
        match binary.decode(&text) {
            Some(bytes) => super::byte_variant(host, &bytes),
            None if self.dom.six => Err(file::error(
                host,
                true,
                E_INVALIDARG,
                "The parameter is incorrect.\r\n",
            )),
            None => Err(self.bad_typed_text(host, &text, &name)),
        }
    }

    fn set_typed_value(&self, host: &StandardHostServices, value: &Variant) -> HalResult<()> {
        let name = data_type(&self.dom.nodes.borrow(), self.id);
        let binary = name.as_deref().and_then(Binary::named);
        let text = match (binary, byte_array(value)) {
            (Some(binary), Some(bytes)) => binary.encode(&bytes),
            (None, Some(_)) => return Err(refused(host, "xml_typed_value")),
            (binary, None) => {
                let text = text_of(host, value)?;
                if binary.is_some_and(|binary| binary.decode(&text).is_none()) {
                    return Err(self.bad_typed_text(host, &text, &name.unwrap_or_default()));
                }
                line_feeds(&text)
            }
        };
        dom::set_only_text(&mut self.dom.nodes.borrow_mut(), self.id, &text);
        Ok(())
    }

    /// `dataType`: a `dt:dt` attribute, for which `xml` declares the namespace. MSXML 3.0 wants
    /// the text the element has already to be of the type (Excel, xml3).
    fn set_data_type(&self, host: &StandardHostServices, name: &str) -> HalResult<()> {
        let mut nodes = self.dom.nodes.borrow_mut();
        let text = dom::string_value(&nodes, self.id);
        if !self.dom.six && Binary::named(name).is_some_and(|binary| binary.decode(&text).is_none())
        {
            return Err(self.bad_typed_text(host, &text, name));
        }
        match data_type_attribute(&nodes, self.id) {
            Some(id) => dom::set_value(&mut nodes, id, name),
            None => {
                parse::add_attribute(&mut nodes, self.id, "dt:dt", DATA_TYPES, name);
            }
        }
        Ok(())
    }

    fn bad_typed_text(&self, host: &StandardHostServices, text: &str, name: &str) -> HalError {
        let text = format!("Error parsing '{text}' as {name} datatype.\r\n");
        file::error(host, self.dom.six, E_FAIL, &text)
    }

    fn method(
        &self,
        host: &StandardHostServices,
        member: &str,
        args: &[DynamicCallArg],
    ) -> HalResult<Variant> {
        let kind = self.kind();
        let one = |name: &str| argument(host, args, name);
        match member {
            "appendchild" => {
                let child = node_of(host, one("newChild")?)?;
                self.insert_child(host, &child, None)?;
                give_node(host, Some(child.resolve()))
            }
            "insertbefore" => {
                let [child, before] = ordered_arguments(host, args, ["newChild", "refChild"])?;
                let child = node_of(host, required(host, child)?)?;
                let before = before
                    .filter(|value| value.as_object_ref().is_some())
                    .map(|value| node_of(host, value))
                    .transpose()?;
                self.insert_child(host, &child, before.as_ref())?;
                give_node(host, Some(child.resolve()))
            }
            "replacechild" => {
                let [child, old] = ordered_arguments(host, args, ["newChild", "oldChild"])?;
                let child = node_of(host, required(host, child)?)?;
                let old = node_of(host, required(host, old)?)?;
                if !child.is(&old) {
                    let after = self.child_after(&old);
                    self.remove(&old)
                        .map_err(|refusal| self.refusal(host, &refusal))?;
                    let after = after.filter(|after| !after.is(&child));
                    let after = after.or_else(|| self.child_after(&child));
                    if let Err(error) = self.insert_child(host, &child, after.as_ref()) {
                        self.insert_child(host, &old, after.as_ref())?;
                        return Err(error);
                    }
                }
                give_node(host, Some(old))
            }
            "removechild" => {
                let child = node_of(host, one("childNode")?)?;
                self.remove(&child)
                    .map_err(|refusal| self.refusal(host, &refusal))?;
                give_node(host, Some(child))
            }
            "clonenode" => {
                let deep = flag(host, one("deep")?)?;
                let mut copied = Vec::new();
                if kind == Kind::Document {
                    let nodes = self.dom.nodes.borrow();
                    dom::copy(&nodes, 0, deep, &mut copied, &mut Vec::new());
                    let dom = Dom::new(self.dom.six);
                    dom.nodes.replace(copied);
                    dom.settings.replace(self.dom.settings.borrow().clone());
                    let document = Self {
                        dom: Rc::new(dom),
                        id: 0,
                    };
                    return give_node(host, Some(document));
                }
                dom::copy(
                    &self.dom.nodes.borrow(),
                    self.id,
                    deep,
                    &mut copied,
                    &mut Vec::new(),
                );
                self.add_copy(host, copied)
            }
            "selectnodes" | "selectsinglenode" => {
                let query = text_of(host, one("queryString")?)?;
                let found = self.select(host, &query)?;
                if member == "selectnodes" {
                    let found = found.into_iter().map(|id| self.at(id)).collect();
                    return give_list(host, List::Selected(found));
                }
                give_node(host, found.first().map(|&id| self.at(id)))
            }
            "getelementsbytagname" if matches!(kind, Kind::Element | Kind::Document) => {
                let name = text_of(host, one("tagName")?)?;
                let nodes = self.dom.nodes.borrow();
                let found = dom::descendants(&nodes, self.id)
                    .into_iter()
                    .filter(|&id| {
                        nodes[id].kind == Kind::Element && (name == "*" || nodes[id].name == name)
                    })
                    .map(|id| self.at(id))
                    .collect();
                drop(nodes);
                give_list(host, List::Selected(found))
            }
            _ if kind == Kind::Element => self.element_method(host, member, args),
            _ if kind == Kind::Document => self.document_method(host, member, args),
            "appenddata" if matches!(kind, Kind::Text | Kind::CData | Kind::Comment) => {
                let data = line_feeds(&text_of(host, one("data")?)?);
                let mut nodes = self.dom.nodes.borrow_mut();
                nodes[self.id].value.push_str(&data);
                Ok(Variant::empty())
            }
            _ => Err(fault(host, 438)),
        }
    }

    /// The child after `child`.
    fn child_after(&self, child: &Self) -> Option<Self> {
        let nodes = self.dom.nodes.borrow();
        let children = &nodes[self.id].children;
        let at = children.iter().position(|&id| self.at(id).is(child))?;
        children.get(at + 1).map(|&id| self.at(id))
    }

    /// Adds a copied tree, its top node first, outside the document's tree.
    fn add_copy(&self, host: &StandardHostServices, copied: Vec<Node>) -> HalResult<Variant> {
        let mut nodes = self.dom.nodes.borrow_mut();
        let top = nodes.len();
        for mut node in copied {
            node.children.iter_mut().for_each(|id| *id += top);
            node.attributes.iter_mut().for_each(|id| *id += top);
            node.parent = node.parent.map(|id| id + top);
            nodes.push(node);
        }
        nodes[top].space_after = false;
        drop(nodes);
        give_node(host, Some(self.at(top)))
    }

    fn select(&self, host: &StandardHostServices, query: &str) -> HalResult<Vec<usize>> {
        let nodes = self.dom.nodes.borrow();
        let settings = self.dom.settings.borrow();
        let source = Source {
            nodes: &nodes,
            xpath: settings.xpath,
            namespaces: &settings.namespaces,
        };
        query::select(source, self.id, query).map_err(|error| match error {
            Some(text) => file::error(host, self.dom.six, E_FAIL, &text),
            None => refused(host, "xml_query"),
        })
    }

    fn element_method(
        &self,
        host: &StandardHostServices,
        member: &str,
        args: &[DynamicCallArg],
    ) -> HalResult<Variant> {
        match member {
            // The value, or Null without such an attribute.
            "getattribute" | "getattributenode" => {
                let name = text_of(host, argument(host, args, "name")?)?;
                let found = attribute(&self.dom.nodes.borrow(), self.id, &name);
                if member == "getattributenode" {
                    return give_node(host, found.map(|id| self.at(id)));
                }
                Ok(found.map_or_else(Variant::null, |id| {
                    Variant::from_string(dom::value(&self.dom.nodes.borrow(), id).as_str())
                }))
            }
            "setattribute" => {
                let [name, value] = ordered_arguments(host, args, ["name", "value"])?;
                let name = text_of(host, required(host, name)?)?;
                let value = line_feeds(&value_text(host, required(host, value)?)?);
                check_name(host, self.dom.six, Kind::Attribute, &name)?;
                let mut nodes = self.dom.nodes.borrow_mut();
                match attribute(&nodes, self.id, &name) {
                    Some(id) => dom::set_value(&mut nodes, id, &value),
                    None => {
                        let used = dom::prefix(&name);
                        let namespace = if used.is_empty() || used == "xmlns" {
                            String::new()
                        } else {
                            dom::namespace_of_prefix(&nodes, self.id, used)
                        };
                        parse::add_attribute(&mut nodes, self.id, &name, &namespace, &value);
                    }
                }
                Ok(Variant::empty())
            }
            "normalize" if args.is_empty() => {
                dom::normalize(&mut self.dom.nodes.borrow_mut(), self.id);
                Ok(Variant::empty())
            }
            "removeattribute" => {
                let name = text_of(host, argument(host, args, "name")?)?;
                let mut nodes = self.dom.nodes.borrow_mut();
                if let Some(id) = attribute(&nodes, self.id, &name) {
                    dom::detach(&mut nodes, id);
                }
                Ok(Variant::empty())
            }
            "setattributenode" => {
                let node = node_of(host, argument(host, args, "DOMAttribute")?)?;
                self.set_attribute_node(host, &node)
            }
            "removeattributenode" => {
                let node = node_of(host, argument(host, args, "DOMAttribute")?)?;
                let mut nodes = self.dom.nodes.borrow_mut();
                if !Rc::ptr_eq(&self.dom, &node.dom)
                    || !nodes[self.id].attributes.contains(&node.id)
                {
                    return Err(refused(host, "xml_attribute"));
                }
                dom::detach(&mut nodes, node.id);
                drop(nodes);
                give_node(host, Some(node))
            }
            _ => Err(fault(host, 438)),
        }
    }

    /// Puts an attribute on this element and gives the one of that name it replaces, or Nothing.
    fn set_attribute_node(&self, host: &StandardHostServices, node: &Self) -> HalResult<Variant> {
        if node.kind() != Kind::Attribute || node.dom.nodes.borrow()[node.id].parent.is_some() {
            return Err(refused(host, "xml_attribute"));
        }
        let name = node.dom.nodes.borrow()[node.id].name.clone();
        let old = attribute(&self.dom.nodes.borrow(), self.id, &name);
        let new = self.adopt(node);
        let mut nodes = self.dom.nodes.borrow_mut();
        if let Some(old) = old {
            dom::detach(&mut nodes, old);
        }
        nodes[new].parent = Some(self.id);
        nodes[self.id].attributes.push(new);
        drop(nodes);
        give_node(host, old.map(|id| self.at(id)))
    }

    fn create(&self, host: &StandardHostServices, node: Node) -> HalResult<Variant> {
        give_node(host, Some(self.at(self.dom.add(node))))
    }

    fn create_instruction(
        &self,
        host: &StandardHostServices,
        target: &str,
        data: &str,
    ) -> HalResult<Variant> {
        check_name(host, self.dom.six, Kind::Instruction, target)?;
        let id = self.dom.add(Node::new(Kind::Instruction, target, data));
        if target == "xml" {
            let mut nodes = self.dom.nodes.borrow_mut();
            for (name, value) in parse::declaration_attributes(data) {
                parse::add_attribute(&mut nodes, id, &name, "", &value);
            }
        }
        give_node(host, Some(self.at(id)))
    }

    fn document_method(
        &self,
        host: &StandardHostServices,
        member: &str,
        args: &[DynamicCallArg],
    ) -> HalResult<Variant> {
        let one = |name: &str| argument(host, args, name);
        match member {
            "createelement" => {
                let name = text_of(host, one("tagName")?)?;
                check_name(host, self.dom.six, Kind::Element, &name)?;
                self.create(host, Node::new(Kind::Element, &name, ""))
            }
            "createattribute" => {
                let name = text_of(host, one("name")?)?;
                check_name(host, self.dom.six, Kind::Attribute, &name)?;
                self.create(host, Node::new(Kind::Attribute, &name, ""))
            }
            "createtextnode" | "createcomment" | "createcdatasection" => {
                let data = line_feeds(&text_of(host, one("data")?)?);
                let kind = match member {
                    "createtextnode" => Kind::Text,
                    "createcomment" => Kind::Comment,
                    _ => Kind::CData,
                };
                self.create(host, Node::new(kind, "", &data))
            }
            "createprocessinginstruction" => {
                let [target, data] = ordered_arguments(host, args, ["target", "data"])?;
                let target = text_of(host, required(host, target)?)?;
                let data = line_feeds(&text_of(host, required(host, data)?)?);
                self.create_instruction(host, &target, &data)
            }
            "createnode" => {
                let [kind, name, namespace] =
                    ordered_arguments(host, args, ["type", "name", "namespaceURI"])?;
                let kind = required(host, kind)?;
                let name = text_of(host, required(host, name)?)?;
                let namespace = text_of(host, required(host, namespace)?)?;
                let wanted = text_of(host, kind)?.to_ascii_lowercase();
                let kind = [
                    Kind::Element,
                    Kind::Attribute,
                    Kind::Text,
                    Kind::CData,
                    Kind::Instruction,
                    Kind::Comment,
                    Kind::Fragment,
                ]
                .into_iter()
                .find(|&kind| kind.type_string() == wanted || (kind as i32).to_string() == wanted)
                .ok_or_else(|| refused(host, "xml_create_node"))?;
                match kind {
                    Kind::Element | Kind::Attribute => {
                        check_name(host, self.dom.six, kind, &name)?;
                        let mut node = Node::new(kind, &name, "");
                        node.namespace = namespace;
                        self.create(host, node)
                    }
                    Kind::Instruction => self.create_instruction(host, &name, ""),
                    _ => self.create(host, Node::new(kind, "", "")),
                }
            }
            "importnode" if self.dom.six => {
                let [node, deep] = ordered_arguments(host, args, ["node", "deep"])?;
                let node = node_of(host, required(host, node)?)?;
                let deep = flag(host, required(host, deep)?)?;
                let mut copied = Vec::new();
                let nodes = node.dom.nodes.borrow();
                dom::copy(&nodes, node.id, deep, &mut copied, &mut Vec::new());
                drop(nodes);
                self.add_copy(host, copied)
            }
            "loadxml" => {
                let text = variant_to_vba_string(one("bstrXML")?).map_err(|_| fault(host, 13))?;
                let mut units = text.payload_units();
                while let Some((0, rest)) = units.split_last() {
                    units = rest;
                }
                let half = char::decode_utf16(units.iter().copied())
                    .find_map(|c| c.err().map(|half| half.unpaired_surrogate()));
                let text: String = char::decode_utf16(units.iter().copied())
                    .map(|c| c.unwrap_or(parse::HALF_CHARACTER))
                    .collect();
                let loaded = self.load(Ok(text), "", "");
                if let (Some(half), Some(error)) =
                    (half, Rc::get_mut(&mut self.dom.error.borrow_mut()))
                {
                    let place = parse::HALF_CHARACTER as u16;
                    let text = &mut error.source_text;
                    if let Some(unit) = text.iter_mut().find(|unit| **unit == place) {
                        *unit = half;
                    }
                }
                Ok(loaded)
            }
            "load" => self.load_source(host, one("xmlSource")?),
            "save" => self.save(host, one("destination")?),
            "getproperty" => {
                let name = text_of(host, one("name")?)?;
                let settings = self.dom.settings.borrow();
                Ok(match name.to_ascii_lowercase().as_str() {
                    "selectionlanguage" if settings.xpath => Variant::from_string("XPath"),
                    "selectionlanguage" => Variant::from_string("XSLPattern"),
                    "selectionnamespaces" => {
                        Variant::from_string(settings.namespaces_text.as_str())
                    }
                    "prohibitdtd" => Variant::from_bool(settings.prohibit_dtd),
                    _ => return Err(refused(host, "xml_document_property")),
                })
            }
            "setproperty" => {
                let [name, value] = ordered_arguments(host, args, ["name", "value"])?;
                let name = text_of(host, required(host, name)?)?;
                let value = required(host, value)?;
                let mut settings = self.dom.settings.borrow_mut();
                match name.to_ascii_lowercase().as_str() {
                    "selectionlanguage" => {
                        settings.xpath = match text_of(host, value)?.as_str() {
                            "XPath" => true,
                            "XSLPattern" if !self.dom.six => false,
                            _ => return Err(refused(host, "xml_document_property")),
                        }
                    }
                    "selectionnamespaces" => {
                        let text = text_of(host, value)?;
                        settings.namespaces = parse::declaration_attributes(&text)
                            .into_iter()
                            .filter_map(|(name, uri)| {
                                Some((name.strip_prefix("xmlns:")?.to_owned(), uri))
                            })
                            .collect();
                        settings.namespaces_text = text;
                    }
                    "prohibitdtd" => settings.prohibit_dtd = flag(host, value)?,
                    "maxelementdepth" => {
                        settings.max_element_depth =
                            usize::try_from(long_arg(host, Some(value), 0)?).unwrap_or(0);
                    }
                    // XSLT, schemas and documents from the network, which are not served here.
                    "allowdocumentfunction"
                    | "allowxsltscript"
                    | "forcedresync"
                    | "maxxmlsize"
                    | "multipleerrormessages"
                    | "newparser"
                    | "resolveexternals"
                    | "serverhttprequest"
                    | "useinlineschema"
                    | "validateonparse" => {}
                    _ => return Err(refused(host, "xml_document_property")),
                }
                Ok(Variant::empty())
            }
            "nodefromid" => Ok(Variant::nothing()),
            _ => Err(fault(host, 438)),
        }
    }

    /// Makes `text`, which came from the file `path`, the document, and gives whether it could.
    fn load(&self, text: Result<String, ParseError>, path: &str, url: &str) -> Variant {
        let reading = {
            let mut settings = self.dom.settings.borrow_mut();
            url.clone_into(&mut settings.url);
            parse::Reading {
                preserve: settings.preserve_white_space,
                prohibit_type: settings.prohibit_dtd,
                validate: settings.validate_on_parse,
                deepest: Some(settings.max_element_depth).filter(|&deepest| deepest > 0),
            }
        };
        let parsed = text.and_then(|text| parse::parse(&text, reading));
        // The document object and this call hold the tree; any other reference is to a node.
        let others = Rc::strong_count(&self.dom) > 2;
        let (nodes, error, loaded) = match parsed {
            Ok(nodes) => (nodes, ParseError::default(), true),
            Err(mut error) => {
                path.clone_into(&mut error.url);
                (vec![Node::document()], error, false)
            }
        };
        self.dom.install(nodes, others);
        *self.dom.error.borrow_mut() = Rc::new(error);
        Variant::from_bool(loaded)
    }

    fn load_source(&self, host: &StandardHostServices, source: &Variant) -> HalResult<Variant> {
        let Some(object) = source.as_object_ref() else {
            let path = text_of(host, source)?;
            let text = file::read_file(host, &path)?;
            return Ok(self.load(text, &path, &file::file_url(host, &path)));
        };
        let object = object
            .local_state::<BuiltinObject>()
            .ok_or_else(|| refused(host, "xml_load"))?;
        match &*object {
            BuiltinObject::Xml(XmlObject(Object::Node(node))) if node.kind() == Kind::Document => {
                let text = node.xml();
                Ok(self.load(Ok(text), "", ""))
            }
            BuiltinObject::AdoStream(stream) => {
                let bytes = stream
                    .borrow_mut()
                    .take_rest()
                    .ok_or_else(|| refused(host, "xml_load"))?;
                let text = file::decode(&bytes).ok_or_else(|| ParseError {
                    unknown: true,
                    ..ParseError::default()
                });
                Ok(self.load(text, "", ""))
            }
            _ => Err(refused(host, "xml_load")),
        }
    }

    /// `save` to a file, into another document, or to a stream at its position.
    fn save(&self, host: &StandardHostServices, destination: &Variant) -> HalResult<Variant> {
        let text = write::xml(&self.dom.nodes.borrow(), 0, self.style(true));
        let encoding = {
            let nodes = self.dom.nodes.borrow();
            let first = nodes[0].children.first().copied();
            first
                .filter(|&id| nodes[id].kind == Kind::Instruction && nodes[id].name == "xml")
                .and_then(|id| attribute(&nodes, id, "encoding"))
                .map_or_else(String::new, |id| dom::value(&nodes, id))
        };
        let bytes = write::encoded(&text, encoding.trim_matches(is_space))
            .ok_or_else(|| refused(host, "xml_save"))?;
        let Some(object) = destination.as_object_ref() else {
            let path = text_of(host, destination)?;
            file::write_file(host, self.dom.six, &path, &bytes)?;
            return Ok(Variant::empty());
        };
        let object = object
            .local_state::<BuiltinObject>()
            .ok_or_else(|| refused(host, "xml_save"))?;
        match &*object {
            BuiltinObject::Xml(XmlObject(Object::Node(node)))
                if node.kind() == Kind::Document && !node.is(self) =>
            {
                node.load(Ok(self.xml()), "", "");
            }
            BuiltinObject::AdoStream(stream) => stream.borrow_mut().put_bytes(host, &bytes)?,
            _ => return Err(refused(host, "xml_save")),
        }
        Ok(Variant::empty())
    }
}

/// The attribute that holds an element's data type.
fn data_type_attribute(nodes: &[Node], id: usize) -> Option<usize> {
    let mut attributes = nodes[id].attributes.iter().copied();
    attributes
        .find(|&id| nodes[id].namespace == DATA_TYPES && dom::local_name(&nodes[id].name) == "dt")
}

fn data_type(nodes: &[Node], id: usize) -> Option<String> {
    data_type_attribute(nodes, id).map(|id| dom::value(nodes, id))
}
