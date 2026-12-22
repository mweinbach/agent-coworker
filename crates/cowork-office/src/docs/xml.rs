//! A mutable XML tree that writes untouched elements back byte for byte.
//!
//! Word files carry extensions this crate does not know about. Every start tag, comment, and text
//! run keeps its source text, so an edit changes only the nodes it touches. Element names are
//! matched by namespace: `tag` returns `p` for a WordprocessingML paragraph whatever prefix the
//! file uses, and `a:blip` style names for the other vocabularies.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use quick_xml::Reader;
use quick_xml::events::Event;

use super::shared::Shared;
use crate::zip_guard::MAX_DOCUMENT_TEXT;

const MAX_NODES: usize = 10_000_000;
const MAX_DEPTH: usize = 400;
/// A node with its names, values, and text, on average.
const BYTES_PER_NODE: usize = 160;
/// Largest part this module parses or writes.
const MAX_PART_BYTES: usize = 2 * MAX_DOCUMENT_TEXT;

/// Namespaces with a fixed short name here. The second URI is the ISO "strict" one.
const NAMESPACES: &[(&str, &str, &str)] = &[
    (
        "w",
        "http://schemas.openxmlformats.org/wordprocessingml/2006/main",
        "http://purl.oclc.org/ooxml/wordprocessingml/main",
    ),
    (
        "r",
        "http://schemas.openxmlformats.org/officeDocument/2006/relationships",
        "http://purl.oclc.org/ooxml/officeDocument/relationships",
    ),
    (
        "wp",
        "http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing",
        "http://purl.oclc.org/ooxml/drawingml/wordprocessingDrawing",
    ),
    (
        "a",
        "http://schemas.openxmlformats.org/drawingml/2006/main",
        "http://purl.oclc.org/ooxml/drawingml/main",
    ),
    (
        "pic",
        "http://schemas.openxmlformats.org/drawingml/2006/picture",
        "http://purl.oclc.org/ooxml/drawingml/picture",
    ),
    (
        "m",
        "http://schemas.openxmlformats.org/officeDocument/2006/math",
        "http://purl.oclc.org/ooxml/officeDocument/math",
    ),
    (
        "mc",
        "http://schemas.openxmlformats.org/markup-compatibility/2006",
        "",
    ),
    ("v", "urn:schemas-microsoft-com:vml", ""),
    ("o", "urn:schemas-microsoft-com:office:office", ""),
    (
        "w14",
        "http://schemas.microsoft.com/office/word/2010/wordml",
        "",
    ),
    (
        "w15",
        "http://schemas.microsoft.com/office/word/2012/wordml",
        "",
    ),
    (
        "wps",
        "http://schemas.microsoft.com/office/word/2010/wordprocessingShape",
        "",
    ),
    (
        "wpg",
        "http://schemas.microsoft.com/office/word/2010/wordprocessingGroup",
        "",
    ),
    (
        "c",
        "http://schemas.openxmlformats.org/drawingml/2006/chart",
        "http://purl.oclc.org/ooxml/drawingml/chart",
    ),
    (
        "cp",
        "http://schemas.openxmlformats.org/package/2006/metadata/core-properties",
        "",
    ),
    ("dc", "http://purl.org/dc/elements/1.1/", ""),
    ("dcterms", "http://purl.org/dc/terms/", ""),
    ("xsi", "http://www.w3.org/2001/XMLSchema-instance", ""),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId(u32);

#[derive(Debug, Clone, PartialEq)]
struct Element {
    /// The name with this module's prefix; none for WordprocessingML.
    tag: Arc<str>,
    /// The name as written in the file.
    qname: Arc<str>,
    /// Names and values as written in the file.
    attrs: Vec<(Arc<str>, Box<str>)>,
    /// The start tag's place in the source, until an attribute changes.
    source: Option<(u32, u32)>,
}

#[derive(Debug, Clone, PartialEq)]
enum Kind {
    Element(Element),
    /// Escaped text.
    Text(Box<str>),
    /// Comments and processing instructions.
    Other(Box<str>),
}

#[derive(Debug, Clone, PartialEq)]
struct Node {
    parent: Option<NodeId>,
    children: Vec<NodeId>,
    kind: Kind,
}

#[derive(Debug, Clone)]
pub struct Xml {
    source: Arc<str>,
    nodes: Shared<Node>,
    root: NodeId,
    prolog: String,
    epilog: String,
    /// This module's prefix to the file's prefix, for names added later.
    prefixes: HashMap<&'static str, String>,
    names: HashSet<Arc<str>>,
    strict: bool,
}

fn known(uri: &str) -> Option<&'static str> {
    NAMESPACES
        .iter()
        .find(|(_, a, b)| *a == uri || (!b.is_empty() && *b == uri))
        .map(|n| n.0)
}

fn local(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            // Characters XML 1.0 cannot hold.
            '\u{0}'..='\u{8}'
            | '\u{b}'
            | '\u{c}'
            | '\u{e}'..='\u{1f}'
            | '\u{fffe}'
            | '\u{ffff}' => {}
            c => out.push(c),
        }
    }
    out
}

fn unescape(raw: &str) -> Cow<'_, str> {
    if let Some(start) = raw.find("<![CDATA[") {
        let end = raw[start..].find("]]>").map_or(raw.len(), |i| start + i);
        let inner = raw.get(start + 9..end).unwrap_or_default();
        let rest = raw.get(end + 3..).unwrap_or_default();
        return Cow::Owned(format!(
            "{}{inner}{}",
            unescape(&raw[..start]),
            unescape(rest)
        ));
    }
    quick_xml::escape::unescape(raw).unwrap_or(Cow::Borrowed(raw))
}

/// The namespace prefixes declared so far, innermost last.
#[derive(Default)]
struct Scope(Vec<(usize, String, Option<&'static str>)>);

impl Scope {
    fn lookup(&self, prefix: &str) -> Option<&'static str> {
        self.0.iter().rev().find(|s| s.1 == prefix)?.2
    }
}

impl Xml {
    pub fn parse(source: impl Into<Arc<str>>) -> Result<Self, String> {
        let source: Arc<str> = source.into();
        if source.len() > MAX_PART_BYTES {
            return Err("This part of the document is too large.".into());
        }
        let mut xml = Self {
            source: source.clone(),
            nodes: Shared::default(),
            root: NodeId(0),
            prolog: String::new(),
            epilog: String::new(),
            prefixes: HashMap::new(),
            names: HashSet::new(),
            strict: false,
        };
        let (roots, prolog, epilog) = xml.read(&source, true)?;
        let [root] = roots[..] else {
            return Err("The document's XML has no root element.".into());
        };
        xml.root = root;
        xml.prolog = prolog;
        xml.epilog = epilog;
        Ok(xml)
    }

    fn intern(&mut self, name: &str) -> Arc<str> {
        if let Some(name) = self.names.get(name) {
            return name.clone();
        }
        let name: Arc<str> = name.into();
        self.names.insert(name.clone());
        name
    }

    fn push(&mut self, parent: Option<NodeId>, kind: Kind) -> Result<NodeId, String> {
        if self.nodes.len() >= MAX_NODES {
            return Err("The document has too many parts to edit.".into());
        }
        let id = NodeId(self.nodes.len() as u32);
        self.nodes.push(Node {
            parent,
            children: Vec::new(),
            kind,
        });
        if let Some(parent) = parent {
            self.nodes[parent.0 as usize].children.push(id);
        }
        Ok(id)
    }

    /// Adds the nodes in `text`. Source ranges are kept only for the document itself.
    fn read(
        &mut self,
        text: &str,
        document: bool,
    ) -> Result<(Vec<NodeId>, String, String), String> {
        let mut reader = Reader::from_str(text);
        let bad = |e: &dyn std::fmt::Display| format!("The document's XML is damaged: {e}");
        let mut stack: Vec<NodeId> = Vec::new();
        let mut roots = Vec::new();
        let mut scope = Scope::default();
        // Files that never declare a usual prefix still mean the usual thing by it.
        for (prefix, ..) in NAMESPACES {
            scope.0.push((0, (*prefix).to_owned(), Some(prefix)));
        }
        let (mut prolog, mut epilog) = (String::new(), String::new());
        loop {
            let from = reader.buffer_position() as usize;
            let event = reader.read_event().map_err(|e| bad(&e))?;
            let to = reader.buffer_position() as usize;
            let raw = text.get(from..to).unwrap_or_default();
            match event {
                Event::Start(ref e) | Event::Empty(ref e) => {
                    if stack.len() >= MAX_DEPTH {
                        return Err("The document's XML is nested too deeply.".into());
                    }
                    let depth = stack.len() + 1;
                    let mut attrs = Vec::new();
                    for attr in e.attributes() {
                        let attr = attr.map_err(|e| bad(&e))?;
                        let key = attr.key.as_ref();
                        let value: &str = &attr.value;
                        let declared = if key == "xmlns" {
                            Some("")
                        } else {
                            key.strip_prefix("xmlns:")
                        };
                        if let Some(prefix) = declared {
                            let ns = known(&unescape(value));
                            scope.0.push((depth, prefix.to_owned(), ns));
                            if let Some(ns) = ns
                                && document
                                && stack.is_empty()
                                && !prefix.is_empty()
                            {
                                self.prefixes.entry(ns).or_insert_with(|| prefix.to_owned());
                                self.strict |= value.starts_with("http://purl.oclc.org/ooxml/");
                            }
                        }
                        attrs.push((self.intern(key), value.into()));
                    }
                    let name = e.name();
                    let qname: &str = name.as_ref();
                    let (prefix, plain) = qname.split_once(':').unwrap_or(("", qname));
                    let tag = match scope.lookup(prefix) {
                        Some("w") => self.intern(plain),
                        Some(ns) => self.intern(&format!("{ns}:{plain}")),
                        None => self.intern(&format!("?:{qname}")),
                    };
                    let qname = self.intern(qname);
                    let element = Element {
                        tag,
                        qname,
                        attrs,
                        source: document.then_some((from as u32, to as u32)),
                    };
                    let id = self.push(stack.last().copied(), Kind::Element(element))?;
                    if stack.is_empty() {
                        roots.push(id);
                    }
                    if matches!(event, Event::Start(_)) {
                        stack.push(id);
                    } else {
                        scope.0.retain(|s| s.0 < depth);
                    }
                }
                Event::End(_) => {
                    let depth = stack.len();
                    stack.pop();
                    while scope.0.last().is_some_and(|s| s.0 >= depth) {
                        scope.0.pop();
                    }
                }
                Event::Text(_) | Event::GeneralRef(_) | Event::CData(_) => {
                    let Some(&parent) = stack.last() else {
                        if roots.is_empty() {
                            prolog.push_str(raw);
                        } else {
                            epilog.push_str(raw);
                        }
                        continue;
                    };
                    let last = self.nodes[parent.0 as usize].children.last().copied();
                    if let Some(last) = last
                        && let Kind::Text(before) = &mut self.nodes[last.0 as usize].kind
                    {
                        *before = format!("{before}{raw}").into();
                    } else {
                        self.push(Some(parent), Kind::Text(raw.into()))?;
                    }
                }
                Event::DocType(_) => {
                    return Err("The document's XML has a DTD, which is not allowed.".into());
                }
                Event::Eof => break,
                _ => match stack.last() {
                    Some(&parent) => {
                        self.push(Some(parent), Kind::Other(raw.into()))?;
                    }
                    None if roots.is_empty() => prolog.push_str(raw),
                    None => epilog.push_str(raw),
                },
            }
        }
        if !stack.is_empty() {
            return Err("The document's XML ends too early.".into());
        }
        Ok((roots, prolog, epilog))
    }

    /// Parses new elements written with this module's prefixes (`w:p`, `a:blip`). The result is
    /// not in the tree yet.
    pub fn fragment(&mut self, text: &str) -> Result<NodeId, String> {
        let (roots, ..) = self.read(text, false)?;
        let [root] = roots[..] else {
            return Err("Expected one element.".into());
        };
        self.adopt_prefixes(root);
        Ok(root)
    }

    /// Renames a new subtree to the prefixes the file uses.
    fn adopt_prefixes(&mut self, root: NodeId) {
        for id in self.descendants(root) {
            let Kind::Element(element) = &self.nodes[id.0 as usize].kind else {
                continue;
            };
            let qname = element.qname.clone();
            let keys: Vec<Arc<str>> = element.attrs.iter().map(|a| a.0.clone()).collect();
            let qname = self.file_name(&qname);
            let keys: Vec<Arc<str>> = keys.iter().map(|k| self.file_name(k)).collect();
            if let Kind::Element(element) = &mut self.nodes[id.0 as usize].kind {
                element.qname = qname;
                for (attr, key) in element.attrs.iter_mut().zip(keys) {
                    attr.0 = key;
                }
            }
        }
    }

    /// `w:val` with the prefix the file uses, declaring the namespace when it is new.
    fn file_name(&mut self, name: &str) -> Arc<str> {
        let Some((prefix, plain)) = name.split_once(':') else {
            return self.intern(name);
        };
        let Some((ns, uri, strict_uri)) = NAMESPACES.iter().find(|n| n.0 == prefix) else {
            return self.intern(name);
        };
        if let Some(actual) = self.prefixes.get(ns) {
            let full = format!("{actual}:{plain}");
            return self.intern(&full);
        }
        let taken = |p: &str| self.attr(self.root, &format!("xmlns:{p}")).is_some();
        let mut actual = (*ns).to_owned();
        while taken(&actual) {
            actual.push('x');
        }
        let uri = if self.strict && !strict_uri.is_empty() {
            strict_uri
        } else {
            uri
        };
        let key = self.intern(&format!("xmlns:{actual}"));
        let root = self.root;
        if let Kind::Element(element) = &mut self.nodes[root.0 as usize].kind {
            element.attrs.push((key, (*uri).into()));
            element.source = None;
        }
        self.prefixes.insert(ns, actual.clone());
        // Readers that do not know these must be told to skip them.
        if matches!(*ns, "w14" | "w15") {
            let ignorable = self
                .attr(root, "Ignorable")
                .unwrap_or_default()
                .into_owned();
            let value = format!("{ignorable} {actual}");
            self.set_attr(root, "mc:Ignorable", value.trim());
        }
        let full = format!("{actual}:{plain}");
        self.intern(&full)
    }

    /// The nodes of this tree that are not the same in an earlier or later version of it. `None`
    /// for a tree of another file.
    pub fn differences(&self, other: &Self) -> Option<Vec<NodeId>> {
        let is_version = Arc::ptr_eq(&self.source, &other.source);
        is_version.then(|| {
            let places = self.nodes.differences(&other.nodes).into_iter();
            let own = places.filter(|i| *i < self.nodes.len());
            own.map(|i| NodeId(i as u32)).collect()
        })
    }

    /// Roughly the memory that this version needs on top of another one.
    pub fn not_shared_with(&self, other: &Self) -> usize {
        self.nodes.not_shared_with(&other.nodes) * BYTES_PER_NODE
    }

    pub fn root(&self) -> NodeId {
        self.root
    }

    fn element(&self, id: NodeId) -> Option<&Element> {
        match &self.nodes[id.0 as usize].kind {
            Kind::Element(e) => Some(e),
            _ => None,
        }
    }

    /// The element's name, or an empty string for text.
    pub fn tag(&self, id: NodeId) -> &str {
        self.element(id).map_or("", |e| &e.tag)
    }

    pub fn is(&self, id: NodeId, tag: &str) -> bool {
        self.tag(id) == tag
    }

    /// An attribute by its name without a prefix, or by its full name when that has one.
    pub fn attr(&self, id: NodeId, name: &str) -> Option<Cow<'_, str>> {
        let element = self.element(id)?;
        let value = element.attrs.iter().find(|(key, _)| {
            if name.contains(':') {
                **key == *name
            } else {
                local(key) == name && !key.starts_with("xmlns")
            }
        })?;
        Some(unescape(&value.1))
    }

    pub fn attrs(&self, id: NodeId) -> impl Iterator<Item = (&str, Cow<'_, str>)> {
        self.element(id)
            .into_iter()
            .flat_map(|e| e.attrs.iter().map(|(k, v)| (local(k), unescape(v))))
    }

    /// Sets an attribute given with this module's prefix, such as `w:val`.
    pub fn set_attr(&mut self, id: NodeId, name: &str, value: &str) {
        let plain = local(name);
        let value: Box<str> = escape(value).into();
        let new_name = match self.element(id) {
            Some(e) if e.attrs.iter().any(|a| local(&a.0) == plain) => None,
            Some(_) => Some(self.file_name(name)),
            None => return,
        };
        let Kind::Element(element) = &mut self.nodes[id.0 as usize].kind else {
            return;
        };
        element.source = None;
        match new_name {
            Some(name) => element.attrs.push((name, value)),
            None => {
                if let Some(attr) = element.attrs.iter_mut().find(|a| local(&a.0) == plain) {
                    attr.1 = value;
                }
            }
        }
    }

    pub fn remove_attr(&mut self, id: NodeId, name: &str) {
        if self.attr(id, name).is_none() {
            return;
        }
        if let Kind::Element(element) = &mut self.nodes[id.0 as usize].kind {
            element.attrs.retain(|a| local(&a.0) != name);
            element.source = None;
        }
    }

    /// Changes `w:t` to `w:delText` and the like. `name` is a WordprocessingML name.
    pub fn rename(&mut self, id: NodeId, name: &str) {
        let qname = self.file_name(&format!("w:{name}"));
        let tag = self.intern(name);
        if let Kind::Element(element) = &mut self.nodes[id.0 as usize].kind {
            element.tag = tag;
            element.qname = qname;
            element.source = None;
        }
    }

    pub fn parent(&self, id: NodeId) -> Option<NodeId> {
        self.nodes[id.0 as usize].parent
    }

    pub fn children(&self, id: NodeId) -> &[NodeId] {
        &self.nodes[id.0 as usize].children
    }

    /// The children from a position on, as a copy so that they can be moved.
    pub fn children_from(&self, id: NodeId, from: usize) -> Vec<NodeId> {
        self.children(id)[from..].to_vec()
    }

    pub fn elements(&self, id: NodeId) -> impl DoubleEndedIterator<Item = NodeId> + '_ {
        self.children(id)
            .iter()
            .copied()
            .filter(|c| self.element(*c).is_some())
    }

    pub fn child(&self, id: NodeId, tag: &str) -> Option<NodeId> {
        self.elements(id).find(|c| self.is(*c, tag))
    }

    pub fn all<'a>(&'a self, id: NodeId, tag: &'a str) -> impl Iterator<Item = NodeId> + 'a {
        self.elements(id).filter(move |c| self.is(*c, tag))
    }

    /// Follows one child per name.
    pub fn path(&self, id: NodeId, tags: &[&str]) -> Option<NodeId> {
        tags.iter().try_fold(id, |at, tag| self.child(at, tag))
    }

    /// The `w:val` of a child element.
    pub fn val(&self, id: NodeId, tag: &str) -> Option<Cow<'_, str>> {
        self.attr(self.child(id, tag)?, "val")
    }

    /// The node and everything under it, in document order.
    pub fn descendants(&self, id: NodeId) -> Vec<NodeId> {
        let mut out = Vec::new();
        let mut stack = vec![id];
        while let Some(id) = stack.pop() {
            out.push(id);
            stack.extend(self.children(id).iter().rev());
        }
        out
    }

    pub fn ancestors(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        std::iter::successors(self.parent(id), |id| self.parent(*id))
    }

    /// Whether the node is still part of the document.
    pub fn attached(&self, id: NodeId) -> bool {
        id == self.root || self.ancestors(id).last() == Some(self.root)
    }

    /// The text directly inside an element.
    pub fn text(&self, id: NodeId) -> Cow<'_, str> {
        let mut parts =
            self.children(id)
                .iter()
                .filter_map(|c| match &self.nodes[c.0 as usize].kind {
                    Kind::Text(raw) => Some(unescape(raw)),
                    _ => None,
                });
        let first = parts.next().unwrap_or_default();
        match parts.next() {
            None => first,
            Some(second) => Cow::Owned(first.into_owned() + &second + &parts.collect::<String>()),
        }
    }

    /// Replaces everything inside an element with text.
    pub fn set_text(&mut self, id: NodeId, text: &str) {
        for child in std::mem::take(&mut self.nodes[id.0 as usize].children) {
            self.nodes[child.0 as usize].parent = None;
        }
        let kept: String = text
            .chars()
            .filter(|c| !matches!(c, '\u{0}'..='\u{8}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}'))
            .collect();
        if kept.starts_with(char::is_whitespace)
            || kept.ends_with(char::is_whitespace)
            || kept.contains("  ")
        {
            let has_space = self.attr(id, "xml:space").is_some();
            if !has_space && let Kind::Element(e) = &mut self.nodes[id.0 as usize].kind {
                e.attrs.push(("xml:space".into(), "preserve".into()));
                e.source = None;
            }
        }
        if !kept.is_empty() {
            // Running out of node ids is reported when the part is written.
            let _ = self.push(Some(id), Kind::Text(escape(&kept).into()));
        }
    }

    pub fn index_in_parent(&self, id: NodeId) -> usize {
        self.parent(id)
            .and_then(|p| self.children(p).iter().position(|c| *c == id))
            .unwrap_or(0)
    }

    pub fn detach(&mut self, id: NodeId) {
        if let Some(parent) = self.nodes[id.0 as usize].parent.take() {
            self.nodes[parent.0 as usize].children.retain(|c| *c != id);
        }
    }

    pub fn insert(&mut self, parent: NodeId, index: usize, id: NodeId) {
        self.detach(id);
        self.nodes[id.0 as usize].parent = Some(parent);
        let children = &mut self.nodes[parent.0 as usize].children;
        let index = index.min(children.len());
        children.insert(index, id);
    }

    pub fn append(&mut self, parent: NodeId, id: NodeId) {
        self.insert(parent, usize::MAX, id);
    }

    pub fn insert_before(&mut self, sibling: NodeId, id: NodeId) {
        self.detach(id);
        if let Some(parent) = self.parent(sibling) {
            self.insert(parent, self.index_in_parent(sibling), id);
        }
    }

    pub fn insert_after(&mut self, sibling: NodeId, id: NodeId) {
        self.detach(id);
        if let Some(parent) = self.parent(sibling) {
            self.insert(parent, self.index_in_parent(sibling) + 1, id);
        }
    }

    /// Puts `id` in `sibling`'s place.
    pub fn replace(&mut self, sibling: NodeId, id: NodeId) {
        self.insert_before(sibling, id);
        self.detach(sibling);
    }

    /// Replaces an element with its children.
    pub fn unwrap(&mut self, id: NodeId) {
        for child in self.children(id).to_vec() {
            self.insert_before(id, child);
        }
        self.detach(id);
    }

    /// Puts a new wrapper element around `id`.
    pub fn wrap(&mut self, id: NodeId, wrapper: NodeId) {
        self.insert_before(id, wrapper);
        self.append(wrapper, id);
    }

    /// A copy of an element and its attributes, without its contents.
    pub fn clone_shallow(&mut self, id: NodeId) -> Result<NodeId, String> {
        let kind = self.nodes[id.0 as usize].kind.clone();
        self.push(None, kind)
    }

    pub fn clone_subtree(&mut self, id: NodeId) -> Result<NodeId, String> {
        let kind = self.nodes[id.0 as usize].kind.clone();
        let copy = self.push(None, kind)?;
        for child in self.children(id).to_vec() {
            let child = self.clone_subtree(child)?;
            self.append(copy, child);
        }
        Ok(copy)
    }

    /// Copies an element from another document's tree. The copy is not in this tree yet.
    pub fn import(&mut self, other: &Self, id: NodeId) -> Result<NodeId, String> {
        let copy = self.import_nodes(other, id)?;
        // A prefix that is declared further up there can mean something else, or nothing, here.
        let mut used: Vec<&str> = Vec::new();
        for element in other
            .descendants(id)
            .into_iter()
            .filter_map(|n| other.element(n))
        {
            let names = std::iter::once(&element.qname).chain(element.attrs.iter().map(|a| &a.0));
            used.extend(names.filter_map(|n| Some(n.split_once(':')?.0)));
            // `Requires` lists prefixes.
            let lists = element.attrs.iter().filter(|a| *a.0 == *"Requires");
            used.extend(lists.flat_map(|a| a.1.split_whitespace()));
        }
        used.sort_unstable();
        used.dedup();
        for prefix in used.into_iter().filter(|p| !matches!(*p, "xml" | "xmlns")) {
            let name = format!("xmlns:{prefix}");
            let there = std::iter::once(id)
                .chain(other.ancestors(id))
                .find_map(|n| other.attr(n, &name));
            let Some(there) = there.filter(|t| self.attr(self.root, &name).as_ref() != Some(t))
            else {
                continue;
            };
            if self.attr(copy, &name).is_none() {
                let key = self.intern(&name);
                if let Kind::Element(element) = &mut self.nodes[copy.0 as usize].kind {
                    element.attrs.push((key, escape(&there).into()));
                    element.source = None;
                }
            }
        }
        Ok(copy)
    }

    fn import_nodes(&mut self, other: &Self, id: NodeId) -> Result<NodeId, String> {
        let mut kind = other.nodes[id.0 as usize].kind.clone();
        if let Kind::Element(element) = &mut kind
            && !Arc::ptr_eq(&self.source, &other.source)
        {
            element.source = None;
        }
        let copy = self.push(None, kind)?;
        for child in other.children(id) {
            let child = self.import_nodes(other, *child)?;
            self.append(copy, child);
        }
        Ok(copy)
    }

    /// The attributes in an element, and in what is inside it, that name a relationship: the
    /// element, the attribute as written, and the relationship's id.
    pub fn relations(&self, id: NodeId) -> Vec<(NodeId, String, String)> {
        let own = self.prefixes.get("r").map_or("r", String::as_str);
        let is_relation = |key: &str| {
            key.split_once(':')
                .is_some_and(|(prefix, _)| prefix == own || prefix == "r")
        };
        let mut out = Vec::new();
        for node in self.descendants(id) {
            let attrs = self.element(node).into_iter().flat_map(|e| &e.attrs);
            for (key, value) in attrs.filter(|a| is_relation(&a.0)) {
                out.push((node, key.to_string(), unescape(value).into_owned()));
            }
        }
        out
    }

    /// Changes an attribute that is there, by its name as written.
    pub fn change_attr(&mut self, id: NodeId, key: &str, value: &str) {
        if let Kind::Element(element) = &mut self.nodes[id.0 as usize].kind
            && let Some(attr) = element.attrs.iter_mut().find(|a| *a.0 == *key)
        {
            attr.1 = escape(value).into();
            element.source = None;
        }
    }

    /// Puts a property into its container, replacing one with the same name. Word rejects some
    /// files whose properties are out of order, so `order` lists the names in schema order.
    pub fn put(&mut self, parent: NodeId, id: NodeId, order: &[&str]) {
        let tag = self.tag(id).to_owned();
        if let Some(old) = self.child(parent, &tag) {
            self.replace(old, id);
            return;
        }
        let rank = |tag: &str| order.iter().position(|o| *o == tag).unwrap_or(order.len());
        let mine = rank(&tag);
        let next = self.elements(parent).find(|c| rank(self.tag(*c)) > mine);
        match next {
            Some(next) => self.insert_before(next, id),
            None => self.append(parent, id),
        }
    }

    /// Removes every direct child with this name.
    pub fn remove_all(&mut self, parent: NodeId, tag: &str) {
        for child in self.all(parent, tag).collect::<Vec<_>>() {
            self.detach(child);
        }
    }

    /// The first child with this name, creating it at the front when missing.
    pub fn ensure_first(&mut self, parent: NodeId, tag: &str) -> Result<NodeId, String> {
        if let Some(child) = self.child(parent, tag) {
            return Ok(child);
        }
        let child = self.fragment(&format!("<w:{tag}/>"))?;
        self.insert(parent, 0, child);
        Ok(child)
    }

    pub fn write(&self) -> Result<String, String> {
        if self.nodes.len() >= MAX_NODES {
            return Err("The document has too many parts to edit.".into());
        }
        let mut out = String::with_capacity(self.source.len() + 1024);
        out.push_str(&self.prolog);
        self.write_node(self.root, &mut out);
        out.push_str(&self.epilog);
        if out.len() > MAX_PART_BYTES {
            return Err("The edited document is too large.".into());
        }
        Ok(out)
    }

    /// One element and its contents as written in the file.
    pub fn outer(&self, id: NodeId) -> String {
        let mut out = String::new();
        self.write_node(id, &mut out);
        out
    }

    fn write_node(&self, id: NodeId, out: &mut String) {
        let node = &self.nodes[id.0 as usize];
        let element = match &node.kind {
            Kind::Text(raw) | Kind::Other(raw) => {
                out.push_str(raw);
                return;
            }
            Kind::Element(element) => element,
        };
        let raw = element
            .source
            .and_then(|(from, to)| self.source.get(from as usize..to as usize));
        let empty = node.children.is_empty();
        match raw {
            Some(raw) => match raw.strip_suffix("/>") {
                Some(_) if empty => {
                    out.push_str(raw);
                    return;
                }
                Some(open) => {
                    out.push_str(open);
                    out.push('>');
                }
                None => out.push_str(raw),
            },
            None => {
                out.push('<');
                out.push_str(&element.qname);
                for (key, value) in &element.attrs {
                    // Source values can be in single quotes and hold double ones.
                    let value = value.replace('"', "&quot;");
                    out.push_str(&format!(" {key}=\"{value}\""));
                }
                if empty {
                    out.push_str("/>");
                    return;
                }
                out.push('>');
            }
        }
        for child in &node.children {
            self.write_node(*child, out);
        }
        out.push_str("</");
        out.push_str(&element.qname);
        out.push('>');
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE: &str = concat!(
        "<?xml version=\"1.0\"?>\n<x:document xmlns:x=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\" ",
        "xmlns:q='urn:other' ><!-- kept --><x:body><x:p  x:rsid='1'><x:r><x:t>a &amp; b</x:t></x:r><q:odd k=\"&lt;\"/></x:p></x:body></x:document>\n",
    );

    #[test]
    fn unchanged_documents_are_written_byte_for_byte() {
        let xml = Xml::parse(SOURCE).unwrap();
        assert_eq!(xml.write().unwrap(), SOURCE);
    }

    #[test]
    fn edits_use_the_prefix_of_the_file_and_leave_the_rest_alone() {
        let mut xml = Xml::parse(SOURCE).unwrap();
        let body = xml.child(xml.root(), "body").unwrap();
        let p = xml.child(body, "p").unwrap();
        let t = xml.path(p, &["r", "t"]).unwrap();
        assert_eq!(xml.text(t), "a & b");
        let new = xml
            .fragment("<w:p><w:r><w:t>new</w:t></w:r></w:p>")
            .unwrap();
        xml.insert_after(p, new);
        xml.set_attr(new, "w14:paraId", "00000001");
        let out = xml.write().unwrap();
        assert!(out.contains("<x:p  x:rsid='1'><x:r><x:t>a &amp; b</x:t></x:r><q:odd k=\"&lt;\"/></x:p><x:p w14:paraId=\"00000001\"><x:r>"), "{out}");
        assert!(out.contains("mc:Ignorable=\"w14\""), "{out}");
        Xml::parse(out).unwrap();
    }

    #[test]
    fn damaged_and_hostile_input_is_an_error() {
        assert!(Xml::parse("<a><b></a>").is_err());
        assert!(Xml::parse("").is_err());
        assert!(Xml::parse("<!DOCTYPE a [<!ENTITY x \"y\">]><a>&x;</a>").is_err());
        assert!(Xml::parse("<a>".repeat(5000)).is_err());
    }
}
