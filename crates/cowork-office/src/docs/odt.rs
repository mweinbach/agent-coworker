//! Reads OpenDocument text with its basic formatting.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use roxmltree::{Document, Node, ParsingOptions};

use crate::html::{
    Align, Block, Cell, Inline, Kind, ListMark, Look, Paragraph, Picture, Rich, Span, Table,
    VerticalAlign,
};
use crate::zip_guard::{BoundedZipArchive, open_bounded_zip, read_zip_bytes, read_zip_text};

use super::convert::{Source, page_length};
use super::package::image_size;

const MAX_DEPTH: usize = 60;
const MAX_ITEMS: usize = 200_000;
const MAX_TEXT: usize = 20 * 1024 * 1024;
const MAX_PICTURES: usize = 300;
const MAX_PICTURE_BYTES: usize = 24 * 1024 * 1024;
const MAX_COLUMNS: usize = 63;
/// Styles based on each other.
const MAX_CHAIN: usize = 32;

/// The settings of a style, and of text once the styles around it are put together.
#[derive(Debug, Clone, Default)]
struct Props {
    parent: Option<String>,
    name: String,
    bold: Option<bool>,
    italic: Option<bool>,
    underline: Option<bool>,
    strike: Option<bool>,
    raised: Option<i8>,
    color: Option<Option<[u8; 3]>>,
    highlight: Option<Option<[u8; 3]>>,
    font: Option<Arc<str>>,
    size: Option<Size>,
    hidden: Option<bool>,
    caps: Option<bool>,
    align: Option<Side>,
    page_break: Option<bool>,
    right_to_left: Option<bool>,
    fill: Option<Option<[u8; 3]>>,
    vertical_align: Option<VerticalAlign>,
    has_border: Option<bool>,
    width: Option<f32>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Size {
    Points(f32),
    /// Of the size it is based on.
    Share(f32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Start,
    End,
    Exact(Align),
}

impl Props {
    /// These settings, with the ones that are missing from `under`.
    fn over(mut self, under: &Self) -> Self {
        macro_rules! fill {
            ($($field:ident),+) => { $( self.$field = self.$field.or_else(|| under.$field.clone()); )+ };
        }
        self.size = match (self.size, under.size) {
            (Some(Size::Share(a)), Some(Size::Points(b))) => Some(Size::Points(a * b)),
            (Some(Size::Share(a)), Some(Size::Share(b))) => Some(Size::Share(a * b)),
            (size, below) => size.or(below),
        };
        fill!(
            bold,
            italic,
            underline,
            strike,
            raised,
            color,
            highlight,
            font,
            hidden,
            caps,
            align,
            page_break,
            right_to_left,
            fill,
            vertical_align,
            has_border,
            width
        );
        self
    }

    fn look(&self) -> Look {
        Look {
            bold: self.bold == Some(true),
            italic: self.italic == Some(true),
            underline: self.underline == Some(true),
            strike: self.strike == Some(true),
            superscript: self.raised == Some(1),
            subscript: self.raised == Some(-1),
            code: false,
            color: self.color.flatten().filter(|c| *c != [0, 0, 0]),
            highlight: self.highlight.flatten(),
            font: self.font.clone(),
            size: match self.size {
                Some(Size::Points(p)) => Some((p * 2.0).round() / 2.0),
                Some(Size::Share(s)) => Some((s * 24.0).round() / 2.0),
                None => None,
            },
        }
    }
}

fn attr<'a>(node: Node<'a, '_>, name: &str) -> Option<&'a str> {
    let found = node.attributes().find(|a| a.name() == name);
    found.map(|a| a.value())
}

fn length(raw: &str) -> Option<f32> {
    let raw = raw.trim();
    let split = raw.find(|c: char| c.is_ascii_alphabetic())?;
    let number: f32 = raw[..split].parse().ok()?;
    let points = match &raw[split..] {
        "pt" => 1.0,
        "in" | "inch" => 72.0,
        "cm" => 72.0 / 2.54,
        "mm" => 7.2 / 2.54,
        "pc" => 12.0,
        "px" => 0.75,
        _ => return None,
    };
    Some(number * points).filter(|p| p.is_finite())
}

fn color(raw: &str) -> Option<[u8; 3]> {
    let c = crate::render::Color::from_hex(raw.trim().strip_prefix('#')?)?;
    Some([c.r, c.g, c.b])
}

fn props_of(style: Node<'_, '_>, fonts: &HashMap<String, Arc<str>>) -> Props {
    let mut out = Props {
        parent: attr(style, "parent-style-name").map(str::to_owned),
        name: attr(style, "display-name")
            .or_else(|| attr(style, "name"))
            .unwrap_or_default()
            .replace("_20_", " "),
        ..Props::default()
    };
    for part in style.children().filter(Node::is_element) {
        let kind = part.tag_name().name();
        for a in part.attributes() {
            let value = a.value();
            match (kind, a.name()) {
                ("text-properties", "font-weight") => {
                    let heavy = value.parse::<u32>().is_ok_and(|w| w >= 600);
                    out.bold = Some(value == "bold" || heavy);
                }
                ("text-properties", "font-style") => out.italic = Some(value != "normal"),
                ("text-properties", "text-underline-style") => {
                    out.underline = Some(value != "none");
                }
                ("text-properties", "text-line-through-style" | "text-line-through-type") => {
                    out.strike = Some(value != "none");
                }
                ("text-properties", "text-position") => {
                    out.raised = Some(match value.split_whitespace().next() {
                        Some("super") => 1,
                        Some("sub") => -1,
                        Some(share) => {
                            let share = share.trim_end_matches('%').parse::<f32>();
                            share.map_or(0, |s| if s == 0.0 { 0 } else { s.signum() as i8 })
                        }
                        None => 0,
                    });
                }
                ("text-properties", "color") => out.color = Some(color(value)),
                ("text-properties", "background-color") => out.highlight = Some(color(value)),
                ("text-properties", "font-name") => {
                    out.font = fonts.get(value).cloned().or_else(|| Some(value.into()));
                }
                ("text-properties", "font-family") if out.font.is_none() => {
                    let first = value.split(',').next().unwrap_or_default();
                    let first = first.trim().trim_matches(['\'', '"']);
                    out.font = (!first.is_empty()).then(|| first.into());
                }
                ("text-properties", "font-size") => {
                    let share = value.strip_suffix('%').and_then(|v| v.parse::<f32>().ok());
                    out.size = match share {
                        Some(share) => Some(Size::Share(share / 100.0)),
                        None => length(value).map(Size::Points),
                    };
                }
                ("text-properties", "display") => out.hidden = Some(value == "none"),
                ("text-properties", "text-transform") => out.caps = Some(value == "uppercase"),
                ("paragraph-properties", "text-align") => {
                    out.align = match value {
                        "center" => Some(Side::Exact(Align::Center)),
                        "justify" => Some(Side::Exact(Align::Justify)),
                        "left" => Some(Side::Exact(Align::Left)),
                        "right" => Some(Side::Exact(Align::Right)),
                        "end" => Some(Side::End),
                        _ => Some(Side::Start),
                    };
                }
                ("paragraph-properties", "break-before") => {
                    out.page_break = Some(value == "page");
                }
                ("paragraph-properties", "writing-mode") => {
                    out.right_to_left = Some(value.starts_with("rl"));
                }
                ("table-cell-properties", "background-color") => out.fill = Some(color(value)),
                ("table-cell-properties", "vertical-align") => {
                    out.vertical_align = match value {
                        "middle" => Some(VerticalAlign::Middle),
                        "bottom" => Some(VerticalAlign::Bottom),
                        _ => Some(VerticalAlign::Top),
                    };
                }
                ("table-cell-properties", name) if name.starts_with("border") => {
                    // The padding and joining of borders have names like theirs.
                    if matches!(
                        name,
                        "border" | "border-top" | "border-left" | "border-right" | "border-bottom"
                    ) {
                        let drawn = !value.is_empty() && value != "none";
                        out.has_border = Some(out.has_border == Some(true) || drawn);
                    }
                }
                ("table-column-properties", "column-width") => out.width = length(value),
                _ => {}
            }
        }
    }
    out
}

#[derive(Default)]
struct Styles {
    /// By family and name.
    all: HashMap<(String, String), Props>,
    /// The base of each family.
    base: HashMap<String, Props>,
    /// For each level of a list, whether it has numbers, and the first one.
    lists: HashMap<String, Vec<(bool, i64)>>,
    fonts: HashMap<String, Arc<str>>,
}

impl Styles {
    fn read(&mut self, xml: &Document<'_>) {
        let nodes = || xml.descendants().filter(Node::is_element);
        for node in nodes().filter(|n| n.tag_name().name() == "font-face") {
            let name = attr(node, "name");
            let family = attr(node, "font-family").map(|f| f.trim_matches(['\'', '"']));
            if let (Some(name), Some(family)) = (name, family) {
                self.fonts.insert(name.into(), family.into());
            }
        }
        for node in nodes() {
            let name = attr(node, "name").unwrap_or_default().to_owned();
            match node.tag_name().name() {
                "style" => {
                    let family = attr(node, "family").unwrap_or_default().to_owned();
                    let props = props_of(node, &self.fonts);
                    self.all.insert((family, name), props);
                }
                "default-style" => {
                    let family = attr(node, "family").unwrap_or_default().to_owned();
                    let props = props_of(node, &self.fonts);
                    self.base.insert(family, props);
                }
                "list-style" => {
                    let levels = node.children().filter(Node::is_element).take(10);
                    let levels = levels.map(|l| {
                        let is_number = l.tag_name().name() == "list-level-style-number"
                            && attr(l, "num-format").is_some_and(|f| !f.is_empty());
                        let start = attr(l, "start-value").and_then(|v| v.parse().ok());
                        (is_number, start.unwrap_or(1))
                    });
                    self.lists.insert(name, levels.collect());
                }
                _ => {}
            }
        }
    }

    /// The settings of a style with all it is based on, and the names on the way.
    fn resolve(&self, family: &str, name: Option<&str>) -> (Props, Vec<String>) {
        let mut out = Props::default();
        let mut names = Vec::new();
        let mut next = name.map(str::to_owned);
        while let Some(name) = next.filter(|_| names.len() < MAX_CHAIN) {
            let Some(props) = self.all.get(&(family.to_owned(), name)) else {
                break;
            };
            names.push(props.name.clone());
            next = props.parent.clone();
            out = out.over(props);
        }
        (out, names)
    }
}

struct Reader<'a> {
    styles: Styles,
    picture: &'a mut dyn FnMut(&str) -> Option<Vec<u8>>,
    out: Rich,
    items: usize,
    text: usize,
    pictures: (usize, usize),
    lists: usize,
    /// The lists and levels that have an item so far.
    begun: HashSet<(usize, usize)>,
}

/// The list around a paragraph.
#[derive(Clone)]
struct Around {
    id: usize,
    level: usize,
    style: Option<String>,
}

/// The archive, when it holds an OpenDocument text.
fn open(bytes: &[u8]) -> Option<BoundedZipArchive<'_>> {
    let mut zip = open_bounded_zip(bytes).ok()?;
    if zip.contains_part("word/document.xml") || !zip.contains_part("mimetype") {
        return None;
    }
    let kind = read_zip_text(&mut zip, "mimetype").ok()?;
    kind.contains("opendocument.text").then_some(zip)
}

pub(super) fn is_odt(bytes: &[u8]) -> bool {
    open(bytes).is_some()
}

pub(super) fn read(bytes: &[u8]) -> Option<Result<Source, String>> {
    let mut zip = open(bytes)?;
    let content = match read_zip_text(&mut zip, "content.xml") {
        Ok(content) => content,
        Err(error) => return Some(Err(error)),
    };
    let styles = read_zip_text(&mut zip, "styles.xml").unwrap_or_default();
    let mut picture = |name: &str| read_zip_bytes(&mut zip, name).ok();
    Some(read_parts(&content, &styles, &mut picture))
}

fn parse(text: &str) -> Result<Document<'_>, String> {
    let options = ParsingOptions {
        nodes_limit: 2_000_000,
        ..ParsingOptions::default()
    };
    Document::parse_with_options(text, options).map_err(|_| "The .odt file is damaged.".to_owned())
}

fn read_parts(
    content: &str,
    styles: &str,
    picture: &mut dyn FnMut(&str) -> Option<Vec<u8>>,
) -> Result<Source, String> {
    let content = parse(content)?;
    let shared = parse(styles).ok();
    let mut all = Styles::default();
    if let Some(shared) = &shared {
        all.read(shared);
    }
    all.read(&content);
    let mut reader = Reader {
        styles: all,
        picture,
        out: Rich::default(),
        items: 0,
        text: 0,
        pictures: (0, 0),
        lists: 0,
        begun: HashSet::new(),
    };
    let mut blocks = Vec::new();
    let body = content.descendants().find(|n| {
        n.tag_name().name() == "text" && n.parent().is_some_and(|p| p.tag_name().name() == "body")
    });
    if let Some(body) = body {
        reader.blocks(body, None, 0, &mut blocks);
    }
    reader.out.blocks = blocks;
    Ok(Source {
        content: reader.out,
        page: shared.as_ref().map(page).unwrap_or_default(),
    })
}

/// The page of the first layout.
fn page(styles: &Document<'_>) -> super::edit::PageSpec {
    let mut out = super::edit::PageSpec::default();
    let named = |tag: &str, name: Option<&str>| {
        styles
            .descendants()
            .find(|n| n.tag_name().name() == tag && (name.is_none() || attr(*n, "name") == name))
    };
    let master = named("master-page", Some("Standard")).or_else(|| named("master-page", None));
    let layout = master.and_then(|m| named("page-layout", attr(m, "page-layout-name")));
    let props = layout.and_then(|l| {
        l.children()
            .find(|n| n.tag_name().name() == "page-layout-properties")
    });
    let Some(props) = props else {
        return out;
    };
    let points = |name: &str, least: f32| page_length(length(attr(props, name)?)?, least);
    out.width = points("page-width", 72.0);
    out.height = points("page-height", 72.0);
    let margin = |name: &str| points(name, 0.0).or_else(|| points("margin", 0.0));
    out.margin_left = margin("margin-left");
    out.margin_right = margin("margin-right");
    out.margin_top = margin("margin-top");
    out.margin_bottom = margin("margin-bottom");
    out
}

impl Reader<'_> {
    fn is_full(&mut self) -> bool {
        let is_full = self.items > MAX_ITEMS || self.text > MAX_TEXT;
        self.out.is_cut |= is_full;
        is_full
    }

    fn blocks(
        &mut self,
        parent: Node<'_, '_>,
        list: Option<&Around>,
        depth: usize,
        out: &mut Vec<Block>,
    ) {
        if depth > MAX_DEPTH {
            self.out.is_cut = true;
            return;
        }
        for node in parent.children().filter(Node::is_element) {
            if self.is_full() {
                return;
            }
            match node.tag_name().name() {
                "p" | "h" => {
                    let paragraph = self.paragraph(node, None, depth);
                    out.push(Block::Paragraph(paragraph));
                }
                "list" => self.list(node, list, depth, out),
                "table" => {
                    let table = self.table(node, depth);
                    if !table.rows.is_empty() {
                        out.push(Block::Table(table));
                    }
                }
                "frame" => {
                    let mut inlines = Vec::new();
                    self.frame(node, &Props::default(), None, depth, &mut inlines);
                    if !inlines.is_empty() {
                        out.push(Block::Paragraph(Paragraph {
                            inlines,
                            ..Paragraph::default()
                        }));
                    }
                }
                "tracked-changes" | "annotation" | "forms" | "sequence-decls" => {}
                _ => self.blocks(node, list, depth + 1, out),
            }
        }
    }

    fn list(
        &mut self,
        node: Node<'_, '_>,
        around: Option<&Around>,
        depth: usize,
        out: &mut Vec<Block>,
    ) {
        if depth > MAX_DEPTH {
            self.out.is_cut = true;
            return;
        }
        let style = attr(node, "style-name").map(str::to_owned);
        let here = match around {
            Some(around) => Around {
                id: around.id,
                level: (around.level + 1).min(8),
                style: style.or_else(|| around.style.clone()),
            },
            None => {
                let goes_on = attr(node, "continue-numbering") == Some("true")
                    || attr(node, "continue-list").is_some();
                if !goes_on || self.lists == 0 {
                    self.lists += 1;
                }
                Around {
                    id: self.lists,
                    level: 0,
                    style,
                }
            }
        };
        let levels = here.style.as_ref().and_then(|s| self.styles.lists.get(s));
        let (ordered, first) = levels
            .and_then(|l| l.get(here.level).copied())
            .unwrap_or((false, 1));
        for item in node.children().filter(Node::is_element) {
            let is_header = item.tag_name().name() == "list-header";
            let start = attr(item, "start-value").and_then(|v| v.parse::<i64>().ok());
            let is_new = self.begun.insert((here.id, here.level));
            for deeper in here.level + 1..9 {
                self.begun.remove(&(here.id, deeper));
            }
            let mut start = start.or((is_new && first != 1).then_some(first));
            let mut continues = is_header;
            for part in item.children().filter(Node::is_element) {
                if self.is_full() {
                    return;
                }
                match part.tag_name().name() {
                    "p" | "h" => {
                        let mark = ListMark {
                            list: here.id,
                            level: here.level as u8,
                            ordered,
                            start: start.take().filter(|_| ordered && !continues),
                            continues,
                        };
                        let paragraph = self.paragraph(part, Some(mark), depth);
                        out.push(Block::Paragraph(paragraph));
                        continues = true;
                    }
                    "list" => self.list(part, Some(&here), depth + 1, out),
                    _ => {}
                }
            }
        }
    }

    fn paragraph(&mut self, node: Node<'_, '_>, list: Option<ListMark>, depth: usize) -> Paragraph {
        self.items += 1;
        let (props, names) = self.styles.resolve("paragraph", attr(node, "style-name"));
        let base = self.styles.base.get("paragraph").cloned();
        let props = props.over(&base.unwrap_or_default());
        let level = attr(node, "outline-level").and_then(|l| l.parse::<u8>().ok());
        let by_name = names.iter().find_map(|n| match n.to_lowercase().as_str() {
            "title" => Some(Kind::Title),
            "subtitle" => Some(Kind::Subtitle),
            "quotations" => Some(Kind::Quote),
            "preformatted text" => Some(Kind::Code),
            _ => None,
        });
        let kind = if node.tag_name().name() == "h" {
            Kind::Heading(level.unwrap_or(1).clamp(1, 6))
        } else {
            by_name.unwrap_or_default()
        };
        let right_to_left = props.right_to_left == Some(true);
        let mut inlines = Vec::new();
        self.inline(node, &props, None, depth, &mut inlines);
        if let Some(Inline::Text(last)) = inlines.last_mut() {
            last.text.truncate(last.text.trim_end_matches(' ').len());
        }
        inlines.retain(|i| !matches!(i, Inline::Text(s) if s.text.is_empty()));
        Paragraph {
            kind,
            align: match props.align {
                Some(Side::Exact(Align::Left)) if !right_to_left => None,
                Some(Side::Exact(align)) => Some(align),
                Some(Side::End) if right_to_left => Some(Align::Left),
                Some(Side::End) => Some(Align::Right),
                Some(Side::Start) | None => right_to_left.then_some(Align::Right),
            },
            right_to_left,
            page_break: props.page_break == Some(true),
            list,
            inlines,
        }
    }

    fn push(&mut self, text: &str, props: &Props, link: Option<&Arc<str>>, out: &mut Vec<Inline>) {
        if props.hidden == Some(true) || text.is_empty() {
            return;
        }
        let text = if props.caps == Some(true) {
            text.to_uppercase()
        } else {
            text.to_owned()
        };
        self.text += text.len();
        let mut look = props.look();
        if link.is_some() {
            (look.color, look.underline) = (None, false);
        }
        match out.last_mut() {
            Some(Inline::Text(last)) if last.look == look && last.link.as_ref() == link => {
                last.text.push_str(&text);
            }
            _ => {
                self.items += 1;
                out.push(Inline::Text(Span {
                    text,
                    look,
                    link: link.cloned(),
                }));
            }
        }
    }

    fn inline(
        &mut self,
        parent: Node<'_, '_>,
        props: &Props,
        link: Option<&Arc<str>>,
        depth: usize,
        out: &mut Vec<Inline>,
    ) {
        if depth > MAX_DEPTH {
            self.out.is_cut = true;
            return;
        }
        for node in parent.children() {
            if self.is_full() {
                return;
            }
            if let Some(text) = node.text().filter(|_| node.is_text()) {
                // Spaces in the file are one space, and none at the start of a paragraph.
                let mut clean = String::with_capacity(text.len());
                let mut after_space = match out.last() {
                    Some(Inline::Text(last)) => last.text.ends_with([' ', '\n']),
                    Some(Inline::Picture(_)) => false,
                    None => true,
                };
                for c in text.chars() {
                    let is_space = matches!(c, ' ' | '\t' | '\n' | '\r');
                    if !(is_space && after_space) {
                        clean.push(if is_space { ' ' } else { c });
                    }
                    after_space = is_space;
                }
                self.push(&clean, props, link, out);
                continue;
            }
            if !node.is_element() {
                continue;
            }
            match node.tag_name().name() {
                "span" => {
                    let (own, _) = self.styles.resolve("text", attr(node, "style-name"));
                    let own = own.over(props);
                    self.inline(node, &own, link, depth + 1, out);
                }
                "a" => {
                    let address: Option<Arc<str>> = attr(node, "href").map(Into::into);
                    self.inline(node, props, address.as_ref().or(link), depth + 1, out);
                }
                "s" => {
                    let count = attr(node, "c").and_then(|c| c.parse().ok());
                    let spaces = " ".repeat(count.unwrap_or(1).min(1_000));
                    self.push(&spaces, props, link, out);
                }
                "tab" => self.push("\t", props, link, out),
                "line-break" => self.push("\n", props, link, out),
                "frame" => self.frame(node, props, link, depth + 1, out),
                "note" => {
                    let body = node.children().find(|n| n.tag_name().name() == "note-body");
                    if let Some(body) = body {
                        self.push(" [", props, link, out);
                        for (index, part) in body.children().filter(Node::is_element).enumerate() {
                            if index > 0 {
                                self.push(" ", props, link, out);
                            }
                            self.inline(part, props, link, depth + 1, out);
                        }
                        self.push("]", props, link, out);
                    }
                }
                "annotation" | "annotation-end" | "ruby-text" | "desc" | "title" => {}
                _ => self.inline(node, props, link, depth + 1, out),
            }
        }
    }

    /// A picture, or the text of a text box.
    fn frame(
        &mut self,
        node: Node<'_, '_>,
        props: &Props,
        link: Option<&Arc<str>>,
        depth: usize,
        out: &mut Vec<Inline>,
    ) {
        let child = |name: &str| node.children().find(|n| n.tag_name().name() == name);
        if let Some(boxed) = child("text-box") {
            self.inline(boxed, props, link, depth + 1, out);
            return;
        }
        // A picture can come in several formats, the best one first.
        let images = node.children().filter(|n| n.tag_name().name() == "image");
        let mut found = None;
        for image in images {
            let name = attr(image, "href").unwrap_or_default();
            let name = name.trim_start_matches("./");
            if self.pictures.0 >= MAX_PICTURES || self.pictures.1 >= MAX_PICTURE_BYTES {
                break;
            }
            if let Some(bytes) = (self.picture)(name).filter(|b| image_size(b).is_some()) {
                found = Some(bytes);
                break;
            }
        }
        let Some(bytes) = found else {
            self.out.skipped_pictures += 1;
            return;
        };
        self.pictures.0 += 1;
        self.pictures.1 += bytes.len();
        self.items += 1;
        let size = |name: &str| length(attr(node, name)?).filter(|p| *p >= 1.0);
        let alt = child("desc").or_else(|| child("title"));
        out.push(Inline::Picture(Picture {
            bytes: bytes.into(),
            width: size("width"),
            height: size("height"),
            alt: alt.and_then(|n| n.text()).unwrap_or_default().to_owned(),
            link: link.cloned(),
        }));
    }

    fn table(&mut self, node: Node<'_, '_>, depth: usize) -> Table {
        let mut out = Table::default();
        self.rows(node, depth, false, &mut out);
        if out.widths.iter().any(|w| *w <= 0.0) {
            out.widths.clear();
        }
        out
    }

    fn rows(&mut self, parent: Node<'_, '_>, depth: usize, is_header: bool, out: &mut Table) {
        if depth > MAX_DEPTH {
            self.out.is_cut = true;
            return;
        }
        let count = |node: Node<'_, '_>, name: &str, most: usize| {
            let value = attr(node, name).and_then(|v| v.parse::<usize>().ok());
            value.unwrap_or(1).clamp(1, most)
        };
        for node in parent.children().filter(Node::is_element) {
            if self.is_full() {
                return;
            }
            match node.tag_name().name() {
                "table-column" => {
                    let (props, _) = self
                        .styles
                        .resolve("table-column", attr(node, "style-name"));
                    let width = props.width.unwrap_or(0.0);
                    let repeated = count(node, "number-columns-repeated", MAX_COLUMNS);
                    out.widths.extend(std::iter::repeat_n(width, repeated));
                }
                "table-header-rows" => self.rows(node, depth + 1, true, out),
                "table-row" => {
                    let mut row = Vec::new();
                    for part in node.children().filter(Node::is_element) {
                        // The space that a merged cell covers has a name of its own.
                        if part.tag_name().name() == "table-cell" {
                            self.cell(part, depth, &mut row, out);
                        }
                    }
                    out.header_rows += usize::from(is_header);
                    out.rows.push(row);
                }
                _ => self.rows(node, depth + 1, is_header, out),
            }
        }
    }

    fn cell(&mut self, node: Node<'_, '_>, depth: usize, row: &mut Vec<Cell>, table: &mut Table) {
        let (props, _) = self.styles.resolve("table-cell", attr(node, "style-name"));
        table.has_borders |= props.has_border == Some(true);
        let mut blocks = Vec::new();
        self.blocks(node, None, depth + 1, &mut blocks);
        let count = |name: &str| {
            let value = attr(node, name).and_then(|v| v.parse::<usize>().ok());
            value.unwrap_or(1).max(1)
        };
        let cell = Cell {
            blocks,
            columns: count("number-columns-spanned").min(MAX_COLUMNS),
            rows: count("number-rows-spanned").min(MAX_ITEMS),
            fill: props.fill.flatten(),
            align: None,
            vertical_align: props.vertical_align,
        };
        for _ in 0..count("number-columns-repeated").min(MAX_COLUMNS) {
            self.items += 1;
            row.push(cell.clone());
        }
    }
}
