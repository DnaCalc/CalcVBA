//! `xml` and `save`: the tree as text.

use super::dom::{Kind, Node, is_space, prefix, value};

/// The document's white space rules for writing.
#[derive(Clone, Copy)]
pub(super) struct Style {
    /// Each node of the document on a line of its own: not in MSXML 6.0 with white space
    /// preserved (Excel, portable-host-shm1 xml3).
    pub lines: bool,
    /// MSXML 6.0, where a line break in an attribute is a reference and an element is inside the
    /// default namespace that code declared around it; in 3.0 neither (Excel, portable-host-cpa1
    /// c6b).
    pub six: bool,
    /// The XML declaration keeps its encoding: in a saved file, not in `xml`, which is a string.
    pub encoding: bool,
}

pub(super) fn xml(nodes: &[Node], id: usize, style: Style) -> String {
    let mut writer = Writer {
        nodes,
        style,
        scope: Vec::new(),
        out: String::new(),
    };
    writer.node(id, 0, "");
    writer.out
}

struct Writer<'n> {
    nodes: &'n [Node],
    style: Style,
    /// The namespace prefixes declared so far.
    scope: Vec<(String, String)>,
    out: String,
}

impl Writer<'_> {
    fn node(&mut self, id: usize, depth: usize, default: &str) {
        let node = &self.nodes[id];
        match node.kind {
            Kind::Document => {
                for &child in &node.children {
                    self.node(child, 0, "");
                    if self.style.lines {
                        self.out.push_str("\r\n");
                    }
                }
            }
            Kind::Fragment => {
                for &child in &node.children {
                    self.node(child, depth, default);
                }
            }
            Kind::Element => self.element(id, depth, default),
            Kind::Attribute => self.attribute(id),
            Kind::Text => escape(&node.value, None, &mut self.out),
            Kind::CData => {
                self.out.push_str("<![CDATA[");
                lines(&node.value, &mut self.out);
                self.out.push_str("]]>");
            }
            Kind::Comment => {
                self.out.push_str("<!--");
                lines(&node.value, &mut self.out);
                self.out.push_str("-->");
            }
            Kind::Instruction => {
                let data = if node.name == "xml" && !self.style.encoding {
                    without_encoding(&node.value)
                } else {
                    node.value.clone()
                };
                self.out.push_str("<?");
                self.out.push_str(&node.name);
                if !data.is_empty() {
                    self.out.push(' ');
                    lines(&data, &mut self.out);
                }
                self.out.push_str("?>");
            }
            Kind::DocumentType => {
                self.out.push_str("<!DOCTYPE ");
                lines(&node.value, &mut self.out);
                self.out.push('>');
            }
        }
    }

    fn element(&mut self, id: usize, depth: usize, default: &str) {
        let nodes = self.nodes;
        let node = &nodes[id];
        let outer = self.scope.len();
        self.out.push('<');
        self.out.push_str(&node.name);
        let mut inner_default = default.to_owned();
        let mut declares_default = false;
        for &attribute in &node.attributes {
            let name = &nodes[attribute].name;
            if name == "xmlns" {
                declares_default = true;
                inner_default = value(nodes, attribute);
            } else if let Some(declared) = name.strip_prefix("xmlns:") {
                self.scope
                    .push((declared.to_owned(), value(nodes, attribute)));
            }
        }
        // Declare what the names need and no element around declares.
        let names = std::iter::once(id).chain(node.attributes.iter().copied());
        for named in names.filter(|&named| !nodes[named].is_declaration()) {
            let Node {
                name, namespace, ..
            } = &nodes[named];
            let used = prefix(name);
            if used.is_empty() {
                if named == id {
                    if !declares_default && namespace != default {
                        self.out.push_str(" xmlns=\"");
                        escape(namespace, Some(self.style), &mut self.out);
                        self.out.push('"');
                    }
                    if !(self.style.six && declares_default) {
                        inner_default = namespace.clone();
                    }
                }
            } else if !namespace.is_empty()
                && used != "xml"
                && self
                    .scope
                    .iter()
                    .rev()
                    .find(|(declared, _)| declared == used)
                    .is_none_or(|(_, uri)| uri != namespace)
            {
                self.out.push_str(&format!(" xmlns:{used}=\""));
                escape(namespace, Some(self.style), &mut self.out);
                self.out.push('"');
                self.scope.push((used.to_owned(), namespace.clone()));
            }
        }
        for &attribute in &node.attributes {
            self.out.push(' ');
            self.attribute(attribute);
        }
        if node.children.is_empty() && !node.end_tag && !node.space_start {
            self.out.push_str("/>");
        } else {
            self.out.push('>');
            let last = node.children.len().wrapping_sub(1);
            if node.space_start {
                self.indent(if node.children.is_empty() {
                    depth
                } else {
                    depth + 1
                });
            }
            for (index, &child) in node.children.iter().enumerate() {
                self.node(child, depth + 1, &inner_default);
                if nodes[child].space_after {
                    self.indent(if index == last { depth } else { depth + 1 });
                }
            }
            self.out.push_str("</");
            self.out.push_str(&node.name);
            self.out.push('>');
        }
        self.scope.truncate(outer);
    }

    fn attribute(&mut self, id: usize) {
        self.out.push_str(&self.nodes[id].name);
        self.out.push_str("=\"");
        escape(&value(self.nodes, id), Some(self.style), &mut self.out);
        self.out.push('"');
    }

    fn indent(&mut self, depth: usize) {
        self.out.push_str("\r\n");
        self.out.extend(std::iter::repeat_n('\t', depth));
    }
}

/// Text with each line feed as a carriage return and a line feed (Excel, xml3).
fn lines(text: &str, out: &mut String) {
    for c in text.chars() {
        if c == '\n' && !out.ends_with('\r') {
            out.push('\r');
        }
        out.push(c);
    }
}

/// Text, or with the document's `attribute` rules an attribute's value.
fn escape(text: &str, attribute: Option<Style>, out: &mut String) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if attribute.is_some() => out.push_str("&quot;"),
            '\n' if attribute.is_some_and(|style| style.six) => out.push_str("&#xA;"),
            '\r' if attribute.is_some_and(|style| style.six) => out.push_str("&#xD;"),
            '\n' => out.push_str("\r\n"),
            c => out.push(c),
        }
    }
}

/// An XML declaration's data without its encoding.
fn without_encoding(data: &str) -> String {
    let Some(start) = data.find("encoding") else {
        return data.to_owned();
    };
    let Some((_, value)) = data[start..].split_once('=') else {
        return data.to_owned();
    };
    let value = value.trim_start_matches(is_space);
    let Some(quote) = value.chars().next().filter(|c| matches!(c, '"' | '\'')) else {
        return data.to_owned();
    };
    let Some(end) = value[1..].find(quote) else {
        return data.to_owned();
    };
    let kept = data[..start].trim_end_matches(is_space);
    format!("{kept}{}", &value[end + 2..])
        .trim_matches(is_space)
        .to_owned()
}

/// The bytes of a saved document: UTF-8 unless its declaration names another encoding, with a
/// byte order mark for UTF-16 alone (Excel, xml3). A character the encoding lacks is written as
/// a reference. `None` for an encoding not known here.
pub(super) fn encoded(text: &str, encoding: &str) -> Option<Vec<u8>> {
    let page = match encoding.to_ascii_lowercase().as_str() {
        "" | "utf-8" => return Some(text.as_bytes().to_vec()),
        "utf-16" => {
            let units = std::iter::once(0xFEFF).chain(text.encode_utf16());
            return Some(units.flat_map(u16::to_le_bytes).collect());
        }
        "us-ascii" => None,
        "iso-8859-1" => Some(None),
        name => Some(Some(
            name.strip_prefix("windows-")?
                .parse::<u16>()
                .ok()
                .filter(|&page| calcvba_runtime::ansi::is_supported_codepage(page))?,
        )),
    };
    let mut bytes = Vec::new();
    for c in text.chars() {
        let known = match page {
            _ if c.is_ascii() => Some(vec![c as u8]),
            None => None,
            Some(None) => u8::try_from(u32::from(c)).ok().map(|byte| vec![byte]),
            Some(Some(page)) => calcvba_runtime::ansi::encode_codepage(
                c.encode_utf8(&mut [0; 4]),
                page,
                false,
                b"?",
            )
            .filter(|(_, replaced)| !replaced)
            .map(|(bytes, _)| bytes),
        };
        match known {
            Some(known) => bytes.extend(known),
            None => bytes.extend(format!("&#{};", u32::from(c)).bytes()),
        }
    }
    Some(bytes)
}
