//! A small lossless XML tree. Unlike a read-only parser it can be changed and written back with
//! everything it does not understand intact.

use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};

use crate::zip_guard::MAX_OOXML_TEXT_CHARS;

const MAX_NODES: usize = 600_000;
const MAX_DEPTH: usize = 200;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Element {
    /// The name as written, with its prefix.
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub children: Vec<Node>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    Element(Element),
    /// Unescaped character data.
    Text(String),
    /// Comments, processing instructions, and CDATA, kept as written.
    Raw(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct XmlDoc {
    pub root: Element,
}

fn local(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

impl Element {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.into(),
            ..Self::default()
        }
    }

    pub fn with(mut self, attrs: &[(&str, &str)]) -> Self {
        for (key, value) in attrs {
            self.set(key, *value);
        }
        self
    }

    pub fn push(&mut self, child: Element) -> &mut Element {
        self.children.push(Node::Element(child));
        match self.children.last_mut() {
            Some(Node::Element(element)) => element,
            _ => unreachable!("an element was just added"),
        }
    }

    pub fn local(&self) -> &str {
        local(&self.name)
    }

    pub fn is(&self, name: &str) -> bool {
        self.local() == name
    }

    /// An attribute without a prefix.
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    /// An attribute with any prefix, such as `r:id`.
    pub fn prefixed(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(key, _)| key.contains(':') && local(key) == name)
            .map(|(_, value)| value.as_str())
    }

    pub fn num(&self, name: &str) -> Option<f32> {
        self.attr(name)?
            .trim()
            .parse()
            .ok()
            .filter(|n: &f32| n.is_finite())
    }

    /// An on/off attribute.
    pub fn flag(&self, name: &str) -> Option<bool> {
        match self.attr(name)?.trim() {
            "1" | "true" | "on" => Some(true),
            "0" | "false" | "off" => Some(false),
            _ => None,
        }
    }

    pub fn set(&mut self, name: &str, value: impl Into<String>) {
        let value = value.into();
        match self.attrs.iter_mut().find(|(key, _)| key == name) {
            Some(slot) => slot.1 = value,
            None => self.attrs.push((name.into(), value)),
        }
    }

    pub fn unset(&mut self, name: &str) {
        self.attrs.retain(|(key, _)| key != name);
    }

    pub fn elements(&self) -> impl DoubleEndedIterator<Item = &Element> {
        self.children.iter().filter_map(|n| match n {
            Node::Element(e) => Some(e),
            _ => None,
        })
    }

    pub fn elements_mut(&mut self) -> impl DoubleEndedIterator<Item = &mut Element> {
        self.children.iter_mut().filter_map(|n| match n {
            Node::Element(e) => Some(e),
            _ => None,
        })
    }

    pub fn named<'a>(&'a self, name: &'a str) -> impl DoubleEndedIterator<Item = &'a Element> {
        self.elements().filter(move |e| e.is(name))
    }

    pub fn child(&self, name: &str) -> Option<&Element> {
        self.elements().find(|e| e.is(name))
    }

    pub fn child_mut(&mut self, name: &str) -> Option<&mut Element> {
        self.elements_mut().find(|e| e.is(name))
    }

    pub fn path(&self, names: &[&str]) -> Option<&Element> {
        names.iter().try_fold(self, |e, name| e.child(name))
    }

    pub fn path_mut(&mut self, names: &[&str]) -> Option<&mut Element> {
        names.iter().try_fold(self, |e, name| e.child_mut(name))
    }

    /// The `val` attribute of a child, which is how most settings are stored.
    pub fn val(&self, name: &str) -> Option<&str> {
        self.child(name)?.attr("val")
    }

    /// All character data below this element.
    pub fn text(&self) -> String {
        fn collect(e: &Element, out: &mut String) {
            for node in &e.children {
                match node {
                    Node::Text(text) => out.push_str(text),
                    Node::Element(e) => collect(e, out),
                    Node::Raw(raw) => {
                        if let Some(data) = raw
                            .strip_prefix("<![CDATA[")
                            .and_then(|r| r.strip_suffix("]]>"))
                        {
                            out.push_str(data);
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
        self.children = vec![Node::Text(text.into())];
    }

    /// Visits this element and everything below it.
    pub fn walk<'a>(&'a self, visit: &mut impl FnMut(&'a Element)) {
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

    pub fn find(&self, name: &str) -> Option<&Element> {
        if self.is(name) {
            return Some(self);
        }
        self.elements().find_map(|e| e.find(name))
    }

    pub fn remove(&mut self, name: &str) {
        self.children
            .retain(|n| !matches!(n, Node::Element(e) if e.is(name)));
    }

    pub fn remove_any(&mut self, names: &[&str]) {
        self.children
            .retain(|n| !matches!(n, Node::Element(e) if names.contains(&e.local())));
    }

    /// Puts `child` where the schema expects it. `order` lists the names that may come before it, so
    /// it goes after the last of those.
    pub fn insert_after(&mut self, before: &[&str], child: Element) -> &mut Element {
        let at = self
            .children
            .iter()
            .rposition(|n| matches!(n, Node::Element(e) if before.contains(&e.local())))
            .map_or(0, |i| i + 1);
        self.children.insert(at, Node::Element(child));
        match &mut self.children[at] {
            Node::Element(e) => e,
            _ => unreachable!("an element was just added"),
        }
    }

    /// The child with this name, added after `before` when missing. It gets this element's prefix
    /// unless `name` has its own.
    pub fn ensure(&mut self, name: &str, before: &[&str]) -> &mut Element {
        let at = self
            .children
            .iter()
            .position(|n| matches!(n, Node::Element(e) if e.is(local(name))));
        match at {
            Some(at) => match &mut self.children[at] {
                Node::Element(e) => e,
                _ => unreachable!("the position names an element"),
            },
            None => self.insert_after(before, Element::new(name)),
        }
    }

    fn write(&self, out: &mut String) {
        out.push('<');
        out.push_str(&self.name);
        for (key, value) in &self.attrs {
            out.push(' ');
            out.push_str(key);
            out.push_str("=\"");
            escape_into(value, true, out);
            out.push('"');
        }
        if self.children.is_empty() {
            out.push_str("/>");
            return;
        }
        out.push('>');
        for child in &self.children {
            match child {
                Node::Element(e) => e.write(out),
                Node::Text(text) => escape_into(text, false, out),
                Node::Raw(raw) => out.push_str(raw),
            }
        }
        out.push_str("</");
        out.push_str(&self.name);
        out.push('>');
    }

    /// The element as XML text.
    pub fn to_xml(&self) -> String {
        let mut out = String::new();
        self.write(&mut out);
        out
    }
}

fn escape_into(value: &str, attribute: bool, out: &mut String) {
    for c in value.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if attribute => out.push_str("&quot;"),
            '\n' if attribute => out.push_str("&#10;"),
            '\t' if attribute => out.push_str("&#9;"),
            '\r' => out.push_str("&#13;"),
            // Not allowed in XML 1.0 at all.
            '\0'..='\x08' | '\x0b' | '\x0c' | '\x0e'..='\x1f' | '\u{fffe}' | '\u{ffff}' => {}
            c => out.push(c),
        }
    }
}

pub fn escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    escape_into(value, true, &mut out);
    out
}

fn unescape(raw: &str) -> String {
    crate::zip_guard::unescape_xml_str(raw)
}

fn start(e: &BytesStart<'_>) -> Result<Element, String> {
    let mut element = Element::new(e.name().as_ref());
    for attr in e.attributes() {
        let attr = attr.map_err(|e| format!("Cannot read an XML attribute: {e}"))?;
        element
            .attrs
            .push((attr.key.as_ref().into(), unescape(&attr.value)));
    }
    Ok(element)
}

impl XmlDoc {
    pub fn parse(source: &str) -> Result<Self, String> {
        if source.len() > MAX_OOXML_TEXT_CHARS * 4 {
            return Err("An Office part is too large.".into());
        }
        let mut reader = Reader::from_str(source);
        let mut stack: Vec<Element> = Vec::new();
        let mut root = None;
        let mut nodes = 0usize;
        loop {
            let event = reader
                .read_event()
                .map_err(|e| format!("Cannot parse Office XML: {e}"))?;
            nodes += 1;
            if nodes > MAX_NODES {
                return Err("An Office part has too many elements.".into());
            }
            let node = match event {
                Event::Start(e) => {
                    if stack.len() >= MAX_DEPTH {
                        return Err("An Office part is nested too deeply.".into());
                    }
                    stack.push(start(&e)?);
                    continue;
                }
                Event::Empty(e) => Node::Element(start(&e)?),
                Event::End(_) => match stack.pop() {
                    Some(done) => Node::Element(done),
                    None => return Err("Cannot parse Office XML.".into()),
                },
                Event::Text(t) => Node::Text(crate::zip_guard::decode_xml_text(&t)),
                Event::GeneralRef(g) => Node::Text(crate::zip_guard::decode_general_ref(&g)),
                Event::CData(c) => Node::Raw(format!("<![CDATA[{}]]>", &*c)),
                Event::Comment(c) => Node::Raw(format!("<!--{}-->", &*c)),
                Event::PI(p) => Node::Raw(format!("<?{}?>", &*p)),
                Event::DocType(_) => {
                    return Err("Office XML must not have a document type.".into());
                }
                Event::Decl(_) => continue,
                Event::Eof => break,
            };
            match (stack.last_mut(), node) {
                (Some(parent), Node::Text(text)) => match parent.children.last_mut() {
                    // Entities split text into pieces. Join them again.
                    Some(Node::Text(before)) => before.push_str(&text),
                    _ => parent.children.push(Node::Text(text)),
                },
                (Some(parent), node) => parent.children.push(node),
                (None, Node::Element(e)) if root.is_none() => root = Some(e),
                _ => {}
            }
        }
        match root {
            Some(root) if stack.is_empty() => Ok(Self { root }),
            _ => Err("An Office part is incomplete.".into()),
        }
    }

    pub fn to_xml(&self) -> String {
        let mut out =
            String::from("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n");
        self.root.write(&mut out);
        out
    }
}

/// Parses a piece of XML that uses the usual `a`, `p`, and `r` prefixes without declaring them.
pub fn snippet(source: &str) -> Result<Element, String> {
    XmlDoc::parse(source).map(|doc| doc.root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_content_survives_a_round_trip() {
        let source = r#"<a:x xmlns:a="urn:a" k="a &amp; &quot;b&quot;&#10;"><!-- c --><b:y b:id="1"/> t &lt; u<![CDATA[<raw>]]></a:x>"#;
        let doc = XmlDoc::parse(source).unwrap();
        assert_eq!(doc.root.attr("k"), Some("a & \"b\"\n"));
        assert!(doc.to_xml().ends_with(source));
        assert_eq!(doc.root.text(), " t < u<raw>");
    }

    #[test]
    fn hostile_xml_is_refused() {
        assert!(XmlDoc::parse("<!DOCTYPE x><x/>").is_err());
        assert!(XmlDoc::parse(&"<x>".repeat(500)).is_err());
        assert!(XmlDoc::parse("<x><y></x>").is_err());
        assert!(XmlDoc::parse("").is_err());
    }
}
