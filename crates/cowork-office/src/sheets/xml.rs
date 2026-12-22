//! A small XML tree that writes back what it read, for the parts of a workbook that are edited.
//!
//! Text, comments, and attribute values stay in their escaped form, so an untouched element is
//! written as it was. Cells are far too many for a tree and have their own reader.

use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};

use crate::zip_guard::unescape_xml_str;

const MAX_DEPTH: usize = 128;
const MAX_NODES: usize = 2_000_000;

#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    Element(Element),
    /// Text in its escaped form.
    Text(String),
    /// Comments, CDATA, and processing instructions.
    Raw(String),
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Element {
    /// The name with its namespace prefix.
    pub name: String,
    attrs: Vec<(String, String)>,
    pub children: Vec<Node>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Document {
    before: String,
    pub root: Element,
    after: String,
}

pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            // XML cannot hold most control characters. Spreadsheets write them as _xHHHH_.
            c if (c as u32) < 0x20 && !matches!(c, '\t' | '\n' | '\r') => {
                out.push_str(&format!("_x{:04X}_", c as u32));
            }
            '\r' => out.push_str("&#13;"),
            c => out.push(c),
        }
    }
    out
}

fn escape_attr(text: &str) -> String {
    escape(text).replace('\n', "&#10;").replace('\t', "&#9;")
}

pub fn local(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

impl Element {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            ..Self::default()
        }
    }

    pub fn with(mut self, name: &str, value: impl std::fmt::Display) -> Self {
        self.set_attr(name, &value.to_string());
        self
    }

    pub fn with_child(mut self, child: Element) -> Self {
        self.push(child);
        self
    }

    pub fn with_text(mut self, text: &str) -> Self {
        self.children.push(Node::Text(escape(text)));
        self
    }

    pub fn from_tag(e: &BytesStart<'_>) -> Result<Self, String> {
        let mut attrs = Vec::new();
        for attr in e.attributes() {
            let attr = attr.map_err(|e| format!("Invalid XML attribute: {e}"))?;
            attrs.push((attr.key.as_ref().to_owned(), attr.value.to_string()));
        }
        Ok(Self {
            name: e.name().as_ref().to_owned(),
            attrs,
            children: Vec::new(),
        })
    }

    pub fn local(&self) -> &str {
        local(&self.name)
    }

    /// The namespace prefix with its colon, or nothing.
    pub fn prefix(&self) -> &str {
        &self.name[..self.name.len() - self.local().len()]
    }

    /// An attribute by its full name.
    pub fn attr(&self, name: &str) -> Option<String> {
        self.attrs
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| unescape_xml_str(value))
    }

    /// A relationship id, whatever prefix its namespace has.
    pub fn rel_id(&self, name: &str) -> Option<String> {
        self.attrs
            .iter()
            .find(|(key, _)| key.contains(':') && local(key) == name)
            .map(|(_, value)| unescape_xml_str(value))
    }

    pub fn number(&self, name: &str) -> Option<f64> {
        let value: f64 = self.attr(name)?.trim().parse().ok()?;
        value.is_finite().then_some(value)
    }

    pub fn index(&self, name: &str) -> Option<usize> {
        self.attr(name)?.trim().parse().ok()
    }

    /// A true or false attribute. `default` applies when it is missing.
    pub fn flag(&self, name: &str, default: bool) -> bool {
        self.attr(name)
            .map_or(default, |v| matches!(v.trim(), "1" | "true" | "on"))
    }

    pub fn set_attr(&mut self, name: &str, value: &str) {
        let value = escape_attr(value);
        match self.attrs.iter_mut().find(|(key, _)| key == name) {
            Some((_, old)) => *old = value,
            None => self.attrs.push((name.to_owned(), value)),
        }
    }

    pub fn remove_attr(&mut self, name: &str) {
        self.attrs.retain(|(key, _)| key != name);
    }

    pub fn attrs(&self) -> impl Iterator<Item = (&str, String)> {
        self.attrs
            .iter()
            .map(|(key, value)| (key.as_str(), unescape_xml_str(value)))
    }

    pub fn elements(&self) -> impl Iterator<Item = &Element> {
        self.children.iter().filter_map(|node| match node {
            Node::Element(e) => Some(e),
            _ => None,
        })
    }

    pub fn elements_mut(&mut self) -> impl Iterator<Item = &mut Element> {
        self.children.iter_mut().filter_map(|node| match node {
            Node::Element(e) => Some(e),
            _ => None,
        })
    }

    pub fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Element> {
        self.elements().filter(move |e| e.local() == name)
    }

    pub fn child(&self, name: &str) -> Option<&Element> {
        self.elements().find(|e| e.local() == name)
    }

    pub fn child_mut(&mut self, name: &str) -> Option<&mut Element> {
        self.elements_mut().find(|e| e.local() == name)
    }

    /// Follows child names down the tree.
    pub fn path(&self, names: &[&str]) -> Option<&Element> {
        names.iter().try_fold(self, |e, name| e.child(name))
    }

    /// The `val` attribute of a child, the usual way DrawingML stores a setting.
    pub fn child_val(&self, name: &str) -> Option<String> {
        self.child(name)?.attr("val")
    }

    pub fn push(&mut self, child: Element) {
        self.children.push(Node::Element(child));
    }

    pub fn remove_all(&mut self, name: &str) {
        self.children
            .retain(|node| !matches!(node, Node::Element(e) if e.local() == name));
    }

    pub fn retain_elements(&mut self, mut keep: impl FnMut(&Element) -> bool) {
        self.children.retain(|node| match node {
            Node::Element(e) => keep(e),
            _ => true,
        });
    }

    /// Puts `child` where `order` says it belongs among its siblings. Elements missing from the
    /// order stay in front of it.
    pub fn insert_ordered(&mut self, child: Element, order: &[&str]) {
        let rank = |name: &str| order.iter().position(|o| *o == name);
        let own = rank(child.local()).unwrap_or(order.len());
        let at = self
            .children
            .iter()
            .position(
                |node| matches!(node, Node::Element(e) if rank(e.local()).is_some_and(|r| r > own)),
            )
            .unwrap_or(self.children.len());
        self.children.insert(at, Node::Element(child));
    }

    /// The child with this name, added in its place when missing.
    pub fn ensure_ordered(&mut self, name: &str, order: &[&str]) -> &mut Element {
        if self.child(name).is_none() {
            let child = Element::new(format!("{}{name}", self.prefix()));
            self.insert_ordered(child, order);
        }
        self.child_mut(name).expect("just inserted")
    }

    /// All text inside, unescaped.
    pub fn text(&self) -> String {
        fn collect(e: &Element, out: &mut String) {
            for node in &e.children {
                match node {
                    Node::Element(e) => collect(e, out),
                    Node::Text(t) => out.push_str(&unescape_xml_str(t)),
                    Node::Raw(raw) => {
                        if let Some(data) = raw.strip_prefix("<![CDATA[") {
                            out.push_str(data.strip_suffix("]]>").unwrap_or(data));
                        }
                    }
                }
            }
        }
        let mut out = String::new();
        collect(self, &mut out);
        out
    }

    pub fn set_text(&mut self, text: &str) {
        self.children = vec![Node::Text(escape(text))];
    }

    /// Calls `visit` on this element and everything below it.
    pub fn walk(&self, visit: &mut impl FnMut(&Element)) {
        visit(self);
        for child in self.elements() {
            child.walk(visit);
        }
    }

    pub fn walk_mut(&mut self, visit: &mut impl FnMut(&mut Element)) {
        visit(self);
        for child in self.elements_mut() {
            child.walk_mut(visit);
        }
    }

    pub fn write(&self, out: &mut String) {
        out.push('<');
        out.push_str(&self.name);
        for (key, value) in &self.attrs {
            out.push(' ');
            out.push_str(key);
            // Values read from single quotes may hold a double quote.
            if value.contains('"') {
                out.push_str(&format!("=\"{}\"", value.replace('"', "&quot;")));
            } else {
                out.push_str("=\"");
                out.push_str(value);
                out.push('"');
            }
        }
        if self.children.is_empty() {
            out.push_str("/>");
            return;
        }
        out.push('>');
        for node in &self.children {
            match node {
                Node::Element(e) => e.write(out),
                Node::Text(text) | Node::Raw(text) => out.push_str(text),
            }
        }
        out.push_str("</");
        out.push_str(&self.name);
        out.push('>');
    }

    pub fn to_xml(&self) -> String {
        let mut out = String::new();
        self.write(&mut out);
        out
    }
}

impl Document {
    pub fn new(root: Element) -> Self {
        Self {
            before: "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n".into(),
            root,
            after: String::new(),
        }
    }

    pub fn parse(xml: &str) -> Result<Self, String> {
        let mut reader = Reader::from_str(xml);
        let mut doc = Self::default();
        let mut stack: Vec<Element> = Vec::new();
        let mut done = false;
        let mut nodes = 0usize;
        loop {
            let start = reader.buffer_position() as usize;
            let event = reader
                .read_event()
                .map_err(|e| format!("Invalid XML: {e}"))?;
            let end = reader.buffer_position() as usize;
            let raw = xml.get(start..end).unwrap_or_default();
            nodes += 1;
            if nodes > MAX_NODES {
                return Err("The XML has too many elements.".into());
            }
            let node = match event {
                Event::Eof => break,
                Event::DocType(_) => {
                    return Err("The XML has a document type declaration.".into());
                }
                Event::Start(e) => {
                    if stack.len() >= MAX_DEPTH {
                        return Err("The XML is nested too deeply.".into());
                    }
                    stack.push(Element::from_tag(&e)?);
                    continue;
                }
                Event::Empty(e) => Node::Element(Element::from_tag(&e)?),
                Event::End(_) => Node::Element(stack.pop().ok_or("Unexpected closing tag.")?),
                Event::Text(_) | Event::GeneralRef(_) => Node::Text(raw.to_owned()),
                _ => Node::Raw(raw.to_owned()),
            };
            match (stack.last_mut(), node) {
                (Some(parent), Node::Text(text)) => match parent.children.last_mut() {
                    Some(Node::Text(last)) => last.push_str(&text),
                    _ => parent.children.push(Node::Text(text)),
                },
                (Some(parent), node) => parent.children.push(node),
                (None, Node::Element(root)) => {
                    if done {
                        return Err("The XML has more than one root element.".into());
                    }
                    doc.root = root;
                    done = true;
                }
                (None, Node::Text(raw) | Node::Raw(raw)) => {
                    if done {
                        doc.after.push_str(&raw);
                    } else {
                        doc.before.push_str(&raw);
                    }
                }
            }
        }
        if !stack.is_empty() {
            return Err("Unclosed XML element.".into());
        }
        if !done {
            return Err("The XML has no root element.".into());
        }
        Ok(doc)
    }

    pub fn to_xml(&self) -> String {
        let mut out = self.before.clone();
        self.root.write(&mut out);
        out.push_str(&self.after);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn untouched_documents_are_written_as_they_were() {
        let xml = r#"<?xml version="1.0"?>
<!-- top --><a xmlns:r="u" b="1 &amp; 2"><r:c r:id="x"/> t &lt; <![CDATA[<raw>]]><d>é</d></a>
"#;
        let doc = Document::parse(xml).unwrap();
        assert_eq!(doc.to_xml(), xml);
        assert_eq!(doc.root.attr("b").as_deref(), Some("1 & 2"));
        assert_eq!(
            doc.root.child("c").unwrap().rel_id("id").as_deref(),
            Some("x")
        );
        assert_eq!(doc.root.text(), " t < <raw>é");
    }

    #[test]
    fn children_go_in_schema_order() {
        let mut doc = Document::parse("<x:s><x:b/><x:d/></x:s>").unwrap();
        doc.root
            .ensure_ordered("c", &["a", "b", "c", "d"])
            .set_attr("v", "\"1\"");
        assert_eq!(
            doc.to_xml(),
            r#"<x:s><x:b/><x:c v="&quot;1&quot;"/><x:d/></x:s>"#
        );
    }

    #[test]
    fn hostile_documents_are_refused() {
        let deep = "<a>".repeat(5000);
        for xml in [
            "",
            "<a>",
            "</a>",
            "<a/><b/>",
            &deep,
            "<!DOCTYPE a [<!ENTITY x \"y\">]><a/>",
        ] {
            assert!(Document::parse(xml).is_err());
        }
    }
}
