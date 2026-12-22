//! The styles of a document, put together from what they are based on.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use super::super::wml::{
    Chars, List, ListLevel, Para, Style, StyleKind, Tab, para_beyond, style_id, text_beyond, usual,
};
use super::looks::{Props, font_family};
use super::values::{Node, attr, child, elements, number_format, twips};

/// Styles based on each other past this many are taken for a loop.
const MAX_CHAIN: usize = 32;
const MAX_STYLES: usize = 4096;
const MAX_LISTS: usize = 2000;

/// Where a style was made. Both files of a document have styles of their own, with names that can
/// be the same, and see the common ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Scope {
    Body,
    /// Headers and footers.
    Bands,
    Common,
}

struct Def<'a> {
    node: Node<'a>,
    parent: Option<&'a str>,
    props: Props,
}

/// A style that the new document has too.
#[derive(Debug)]
pub struct Named {
    pub id: Arc<str>,
    pub chars: Chars,
    pub para: Para,
}

/// Everything that counts for a paragraph or a piece of text.
#[derive(Debug)]
pub struct Full {
    pub props: Props,
    /// What is said apart from the named style.
    pub own: Props,
    pub named: Option<Rc<Named>>,
}

/// The attributes of a style's properties, for styles of other things than text.
pub type Attributes<'a> = Rc<HashMap<&'a str, &'a str>>;

/// A list style and what its paragraphs need to know of it.
#[derive(Debug)]
pub struct ListStyle {
    /// Its place in the lists of the new document.
    pub index: usize,
    /// Whether paragraphs add their own indent to that of the list.
    pub adds_up: bool,
    pub indents: Vec<(i32, i32)>,
}

type Key<'a> = (Scope, &'a str, &'a str);

pub struct Styles<'a> {
    defs: HashMap<Key<'a>, Def<'a>>,
    /// The common styles for text, in the order of the file.
    order: Vec<Key<'a>>,
    ids: HashMap<Key<'a>, Arc<str>>,
    defaults: HashMap<&'a str, Def<'a>>,
    pub lists: Vec<List>,
    list_styles: HashMap<(Scope, &'a str), Rc<ListStyle>>,
    /// The numbering of headings, if they have one.
    pub outline: Option<Rc<ListStyle>>,
    /// Text that nothing says more about.
    pub chars: Chars,
    /// Apple's programs count tabs from the margin and not from the start of the paragraph.
    pub is_apple: bool,
    full: RefCell<HashMap<Key<'a>, Rc<Full>>>,
    named: RefCell<HashMap<Key<'a>, Rc<Named>>>,
    attributes: RefCell<HashMap<Key<'a>, Attributes<'a>>>,
}

/// The name that Word has for the style.
fn word_name(name: &str) -> String {
    let known = match name {
        "Standard" | "Default Paragraph Style" => "Normal",
        "Text body" => "Body Text",
        "Quotations" => "Quote",
        "Preformatted Text" => "HTML Preformatted",
        "Emphasis" | "Title" | "Subtitle" | "Caption" => name,
        "Strong Emphasis" => "Strong",
        "Internet link" => "Hyperlink",
        "Visited Internet Link" => "FollowedHyperlink",
        "Header" => "header",
        "Footer" => "footer",
        "Footnote" => "footnote text",
        "Endnote" => "endnote text",
        "Footnote anchor" => "footnote reference",
        "Endnote anchor" => "endnote reference",
        _ => match name.strip_prefix("Heading ") {
            Some(level) => return format!("heading {level}"),
            None => name,
        },
    };
    known.to_owned()
}

impl<'a> Styles<'a> {
    /// `shared` is the file with the common styles.
    pub fn read(content: Node<'a>, shared: Option<Node<'a>>, is_apple: bool) -> Self {
        let mut fonts = HashMap::new();
        for root in shared.into_iter().chain([content]) {
            for face in root
                .descendants()
                .filter(|n| n.tag_name().name() == "font-face")
            {
                let family = attr(face, "font-family").and_then(font_family);
                if let (Some(name), Some(family)) = (attr(face, "name"), family) {
                    fonts.insert(name, family);
                }
            }
        }
        let mut out = Self {
            defs: HashMap::new(),
            order: Vec::new(),
            ids: HashMap::new(),
            defaults: HashMap::new(),
            lists: Vec::new(),
            list_styles: HashMap::new(),
            outline: None,
            chars: usual(None),
            is_apple,
            full: RefCell::default(),
            named: RefCell::default(),
            attributes: RefCell::default(),
        };
        let mut lists = Vec::new();
        for (root, scope) in [(shared, Scope::Bands), (Some(content), Scope::Body)] {
            for group in root.into_iter().flat_map(elements) {
                let scope = match group.tag_name().name() {
                    "styles" => Scope::Common,
                    "automatic-styles" => scope,
                    _ => continue,
                };
                for node in elements(group) {
                    match node.tag_name().name() {
                        "style" => out.add(node, scope, &fonts),
                        "default-style" => {
                            let family = attr(node, "family").unwrap_or_default();
                            out.defaults.insert(family, Def::read(node, &fonts));
                        }
                        "list-style" | "outline-style" => lists.push((node, scope)),
                        _ => {}
                    }
                }
            }
        }
        if let Some(base) = out.defaults.get("paragraph") {
            out.chars = base
                .props
                .clone()
                .over(&Props {
                    chars: usual(None),
                    ..Props::default()
                })
                .chars;
        }
        let mut used = HashSet::new();
        for key in &out.order {
            let node = out.defs[key].node;
            let name = attr(node, "display-name").unwrap_or(key.2);
            out.ids.insert(*key, style_id(&word_name(name), &mut used));
        }
        for (node, scope) in lists.into_iter().take(MAX_LISTS) {
            out.add_list(node, scope, &fonts);
        }
        out
    }

    fn add(&mut self, node: Node<'a>, scope: Scope, fonts: &HashMap<&str, Arc<str>>) {
        let (Some(family), Some(name)) = (attr(node, "family"), attr(node, "name")) else {
            return;
        };
        let key = (scope, family, name);
        let is_text = matches!(family, "paragraph" | "text");
        if scope == Scope::Common && is_text && self.order.len() < MAX_STYLES {
            self.order.push(key);
        }
        self.defs.insert(key, Def::read(node, fonts));
    }

    fn find(&self, scope: Scope, family: &'a str, name: &'a str) -> Option<(Key<'a>, &Def<'a>)> {
        let keys = [(scope, family, name), (Scope::Common, family, name)];
        keys.into_iter().find_map(|k| Some((k, self.defs.get(&k)?)))
    }

    /// The style and all it is based on, nearest first.
    fn chain(&self, scope: Scope, family: &'a str, name: &'a str) -> Vec<(Key<'a>, &Def<'a>)> {
        let mut out = Vec::new();
        let mut next = Some(name);
        while let Some(found) = next.and_then(|n| self.find(scope, family, n)) {
            if out.len() >= MAX_CHAIN {
                break;
            }
            next = found.1.parent;
            out.push(found);
        }
        out
    }

    /// The properties that a style of the family starts with.
    fn base(&self, family: &str) -> Props {
        let mut out = match family {
            "paragraph" => self.defaults.get(family).map(|d| d.props.clone()),
            _ => return Props::default(),
        }
        .unwrap_or_default();
        out.chars = self.chars.clone();
        out
    }

    fn stack(chain: &[(Key<'a>, &Def<'a>)], base: Props) -> Props {
        let layers = chain.iter().rev().map(|(_, def)| &def.props);
        layers.fold(base, |under, props| props.clone().over(&under))
    }

    /// What counts for text or a paragraph with this style.
    pub fn full(&self, scope: Scope, family: &'a str, name: Option<&'a str>) -> Rc<Full> {
        let name = match (name, family) {
            (Some(name), _) => name,
            (None, "paragraph") => "Standard",
            (None, _) => "",
        };
        let key = (scope, family, name);
        if let Some(full) = self.full.borrow().get(&key) {
            return full.clone();
        }
        let chain = self.chain(scope, family, name);
        let is_common = |link: &(Key<'_>, &Def<'_>)| link.0.0 == Scope::Common;
        let common = chain.iter().position(is_common).unwrap_or(chain.len());
        let named = chain[common..].first().map(|(key, _)| self.named(*key));
        let full = Rc::new(Full {
            props: Self::stack(&chain, self.base(family)),
            own: Self::stack(&chain[..common], Props::default()),
            named: named.or_else(|| {
                let standard = (Scope::Common, "paragraph", "Standard");
                let is_there = family == "paragraph" && self.defs.contains_key(&standard);
                is_there.then(|| self.named(standard))
            }),
        });
        self.full.borrow_mut().insert(key, full.clone());
        full
    }

    fn named(&self, key: Key<'a>) -> Rc<Named> {
        if let Some(named) = self.named.borrow().get(&key) {
            return named.clone();
        }
        let chain = self.chain(key.0, key.1, key.2);
        let props = Self::stack(&chain, self.base(key.1));
        let named = Rc::new(Named {
            id: self
                .ids
                .get(&key)
                .cloned()
                .unwrap_or_else(|| "Normal".into()),
            para: props.whole_para(self.is_apple),
            chars: props.chars,
        });
        self.named.borrow_mut().insert(key, named.clone());
        named
    }

    /// The properties of a style for a table, a frame, or a section.
    pub fn attributes(
        &self,
        scope: Scope,
        family: &'a str,
        name: Option<&'a str>,
    ) -> Attributes<'a> {
        let key = (scope, family, name.unwrap_or_default());
        if let Some(found) = self.attributes.borrow().get(&key) {
            return found.clone();
        }
        let chain = self.chain(scope, family, key.2);
        let layers = chain.iter().map(|(_, def)| def.node);
        let base = self.defaults.get(family).map(|d| d.node);
        let mut out = HashMap::new();
        for node in layers.chain(base) {
            let parts = elements(node).filter(|n| n.tag_name().name().ends_with("-properties"));
            for part in parts {
                for a in part.attributes() {
                    out.entry(a.name()).or_insert(a.value());
                }
            }
        }
        let out = Rc::new(out);
        self.attributes.borrow_mut().insert(key, out.clone());
        out
    }

    /// The element with the properties of a style, for what is inside it.
    pub fn properties(&self, scope: Scope, family: &'a str, name: &'a str) -> Option<Node<'a>> {
        let (_, def) = self.find(scope, family, name)?;
        elements(def.node).find(|n| n.tag_name().name().ends_with("-properties"))
    }

    /// The page style that a paragraph or table starts a new page with.
    pub fn master(&self, scope: Scope, family: &'a str, name: &'a str) -> Option<&'a str> {
        let chain = self.chain(scope, family, name);
        let named = chain
            .iter()
            .find_map(|(_, d)| attr(d.node, "master-page-name"));
        named.filter(|n| !n.is_empty())
    }

    pub fn list_style(&self, scope: Scope, name: &'a str) -> Option<Rc<ListStyle>> {
        let own = self.list_styles.get(&(scope, name));
        own.or_else(|| self.list_styles.get(&(Scope::Common, name)))
            .cloned()
    }

    fn add_list(&mut self, node: Node<'a>, scope: Scope, fonts: &HashMap<&str, Arc<str>>) {
        let mut levels = vec![
            ListLevel {
                format: "none",
                ..ListLevel::default()
            };
            9
        ];
        let mut adds_up = true;
        let mut has_numbers = false;
        for part in elements(node) {
            let place = attr(part, "level").and_then(|l| l.parse::<usize>().ok());
            let Some(level) = place.and_then(|p| levels.get_mut(p.checked_sub(1)?)) else {
                continue;
            };
            has_numbers |= attr(part, "num-format").is_some_and(|f| !f.is_empty());
            let place = place.unwrap_or(1);
            adds_up &= self.read_level(part, scope, place, fonts, level);
        }
        let style = Rc::new(ListStyle {
            index: self.lists.len(),
            adds_up,
            indents: levels
                .iter()
                .map(|l| (l.para.left.unwrap_or(0), l.para.first.unwrap_or(0)))
                .collect(),
        });
        if node.tag_name().name() == "outline-style" {
            if !has_numbers {
                return;
            }
            self.outline = Some(style);
        } else if let Some(name) = attr(node, "name") {
            self.list_styles.insert((scope, name), style);
        }
        self.lists.push(List { levels });
    }

    /// Reads a level of a list. False when its indent stands for that of its paragraphs.
    fn read_level(
        &self,
        node: Node<'a>,
        scope: Scope,
        place: usize,
        fonts: &HashMap<&str, Arc<str>>,
        out: &mut ListLevel,
    ) -> bool {
        let of = |name: &str| attr(node, name);
        let around = [of("num-prefix"), of("num-suffix")].map(Option::unwrap_or_default);
        if node.tag_name().name().ends_with("number")
            || node.tag_name().name() == "outline-level-style"
        {
            let format = number_format(of("num-format").unwrap_or_default());
            out.format = format;
            out.start = of("start-value").and_then(|v| v.parse().ok()).unwrap_or(1);
            let shown = of("display-levels")
                .and_then(|v| v.parse().ok())
                .unwrap_or(1);
            let first = place.saturating_sub(shown).min(place - 1);
            out.text = match of("num-list-format") {
                _ if format == "none" => around.concat(),
                // Such as `(%1%.%2%)`.
                Some(whole) => list_text(whole),
                None => {
                    let numbers: Vec<_> = (first..place).map(|l| format!("%{}", l + 1)).collect();
                    format!("{}{}{}", around[0], numbers.join("."), around[1])
                }
            };
        } else {
            out.format = "bullet";
            let mark = of("bullet-char").unwrap_or("\u{2022}");
            out.text = format!("{}{mark}{}", around[0], around[1]);
        }
        let named = of("style-name").map(|n| self.full(scope, "text", Some(n)));
        let own = Props::read(node, fonts);
        out.chars = match named {
            Some(named) => own.over(&named.props).chars,
            None => own.chars,
        };

        let Some(place) = child(node, "list-level-properties") else {
            return true;
        };
        out.align = match attr(place, "text-align") {
            Some("center") => "center",
            Some("end" | "right") => "right",
            _ => "left",
        };
        let length = |node: Node<'_>, name: &str| attr(node, name).and_then(twips);
        if let Some(label) = child(place, "list-level-label-alignment") {
            let left = length(label, "margin-left").unwrap_or(0);
            out.para.left = Some(left);
            out.para.first = length(label, "text-indent").or(Some(0));
            out.follow = match attr(label, "label-followed-by") {
                Some("space") => "space",
                Some("nothing") => "nothing",
                _ => "tab",
            };
            let stop = length(label, "list-tab-stop-position").filter(|s| *s != left);
            out.para.tabs = stop
                .map(|position| Tab {
                    position,
                    align: "left",
                    leader: "none",
                })
                .into_iter()
                .collect();
            return false;
        }
        let width = length(place, "min-label-width").unwrap_or(0);
        out.para.left = Some(length(place, "space-before").unwrap_or(0) + width);
        out.para.first = Some(-width);
        if width == 0 {
            out.follow = "nothing";
        }
        true
    }

    /// The styles for the new document. Each says what differs from the one it is based on.
    pub fn write(&self) -> Vec<Style> {
        let mut out = Vec::new();
        let mut has_default = false;
        for key in &self.order {
            let node = self.defs[key].node;
            let chain = self.chain(key.0, key.1, key.2);
            // A loop has no start, so it can't be written.
            let base = match chain.len() < MAX_CHAIN {
                true => chain.get(1).map(|(key, _)| self.named(*key)),
                false => None,
            };
            let own = self.named(*key);
            let is_text = key.1 == "text";
            let nothing = (Chars::default(), Para::default());
            let under = match &base {
                Some(base) => (&base.chars, &base.para),
                None if is_text => (&nothing.0, &nothing.1),
                None => (&self.chars, &nothing.1),
            };
            let mut para = para_beyond(&own.para, under.1);
            let level = attr(node, "default-outline-level").and_then(|l| l.parse::<u8>().ok());
            para.outline = level.and_then(|l| l.checked_sub(1)).filter(|l| *l < 9);
            let next = attr(node, "next-style-name").filter(|n| *n != key.2);
            let next = next.and_then(|n| self.ids.get(&(Scope::Common, key.1, n)));
            let is_default = !is_text && key.2 == "Standard";
            has_default |= is_default;
            out.push(Style {
                kind: if is_text {
                    StyleKind::Character
                } else {
                    StyleKind::Paragraph
                },
                id: own.id.clone(),
                name: word_name(attr(node, "display-name").unwrap_or(key.2)),
                based_on: base.as_ref().map(|b| b.id.clone()),
                next: next.cloned(),
                is_default,
                para,
                chars: text_beyond(&own.chars, under.0, None),
            });
        }
        if !has_default {
            out.push(Style {
                kind: StyleKind::Paragraph,
                id: "Normal".into(),
                name: "Normal".into(),
                based_on: None,
                next: None,
                is_default: true,
                para: Para::default(),
                chars: Chars::default(),
            });
        }
        out
    }
}

impl<'a> Def<'a> {
    fn read(node: Node<'a>, fonts: &HashMap<&str, Arc<str>>) -> Self {
        Self {
            node,
            parent: attr(node, "parent-style-name"),
            props: Props::read(node, fonts),
        }
    }
}

/// Turns `%1%.%2%` into `%1.%2`.
fn list_text(whole: &str) -> String {
    let mut out = String::new();
    let mut rest = whole;
    while let Some((before, after)) = rest.split_once('%') {
        out.push_str(before);
        match after.split_once('%') {
            Some((level @ ("1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9"), after)) => {
                out.push('%');
                out.push_str(level);
                rest = after;
            }
            _ => rest = after,
        }
    }
    out.push_str(rest);
    out
}
