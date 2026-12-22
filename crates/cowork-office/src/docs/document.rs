//! An open Word document: its parts, block ids, and sections.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use super::content::{Block, ContentReader};
use super::edit::change_kind;
use super::numbering::Numbering;
use super::package::{Package, Relationship};
use super::props::{Border, border, flag, twips};
use super::shared::Ids;
use super::styles::{Formats, Settings, Styles};
use super::theme::Theme;
use super::xml::{NodeId, Xml};

const MAX_PARAGRAPHS: usize = 1_000_000;

/// An XML part that is read as a tree.
#[derive(Debug, Clone)]
pub struct Part {
    pub xml: Xml,
    /// Paragraph ids. They match `w14:paraId` when the file has it, and are otherwise worked out
    /// from the paragraph's place, then written to the file with the first edit.
    pub ids: Ids,
    pub changed: bool,
}

#[derive(Debug, Clone)]
pub struct Docx {
    pub package: Package,
    pub parts: BTreeMap<String, Part>,
    /// The part with the document's body.
    pub main: String,
    /// Replaced, never changed in place, so readers can tell when the formats are others.
    pub formats: Arc<Formats>,
    used_ids: Arc<HashSet<String>>,
    next_id: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SectionStart {
    NextPage,
    Continuous,
    Column,
    EvenPage,
    OddPage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Which {
    Default,
    First,
    Even,
}

impl Which {
    pub fn name(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::First => "first",
            Self::Even => "even",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Section {
    pub node: Option<NodeId>,
    pub start: SectionStart,
    pub width: f32,
    pub height: f32,
    /// Top, left, bottom, right.
    pub margins: [f32; 4],
    pub header_distance: f32,
    pub footer_distance: f32,
    /// Width of each column and the space after it.
    pub columns: Vec<(f32, f32)>,
    pub column_line: bool,
    pub title_page: bool,
    pub first_number: Option<i64>,
    pub number_format: String,
    pub vertical_center: bool,
    /// Part names of headers and footers, including those carried over from earlier sections.
    pub headers: BTreeMap<Which, String>,
    pub footers: BTreeMap<Which, String>,
    pub borders: [Option<Border>; 4],
    pub borders_from_text: bool,
}

/// The blocks of notes by id.
pub type Notes = HashMap<String, Vec<Block>>;

/// The body and the notes, read from the file.
#[derive(Debug, Clone, Default)]
pub struct Content {
    pub blocks: Arc<Vec<Block>>,
    pub footnotes: Arc<Notes>,
    pub endnotes: Arc<Notes>,
}

/// A paragraph id for a paragraph that has none.
fn derived_id(seed: &str) -> u32 {
    let hash = seed.bytes().fold(0x811c_9dc5_u32, |h, b| {
        (h ^ u32::from(b)).wrapping_mul(0x0100_0193)
    });
    // Word reserves values from 0x80000000 up.
    (hash & 0x7fff_ffff).max(1)
}

impl Docx {
    pub fn open(bytes: &[u8]) -> Result<Self, String> {
        let mut package = Package::open(bytes)?;
        let main = package
            .rels("")
            .iter()
            .find(|r| r.kind == "officeDocument")
            .map(|r| r.target.clone())
            .filter(|m| package.has(m))
            .unwrap_or_else(|| "word/document.xml".into());
        if !package.has(&main) {
            return Err("This is not a Word document: it has no word/document.xml.".into());
        }
        let mut docx = Self {
            package,
            parts: BTreeMap::new(),
            main: main.clone(),
            formats: Arc::default(),
            used_ids: Arc::default(),
            next_id: 0,
        };
        docx.load(&main)?;
        let body = docx.xml(&main).child(docx.xml(&main).root(), "body");
        if body.is_none() {
            return Err("This Word document has no body.".into());
        }
        let related: Vec<Relationship> = docx.package.rels(&main).to_vec();
        for rel in related {
            let wanted = matches!(
                &*rel.kind,
                "styles"
                    | "numbering"
                    | "settings"
                    | "theme"
                    | "footnotes"
                    | "endnotes"
                    | "comments"
                    | "commentsExtended"
                    | "header"
                    | "footer"
            );
            if wanted && !rel.external && docx.package.has(&rel.target) {
                docx.load(&rel.target)?;
            }
        }
        docx.separate_changes();
        docx.refresh_formats();
        Ok(docx)
    }

    /// Some programs give every tracked change the same id, and then one could not be told from
    /// the others. Such ids are replaced, in the same way every time the file is opened.
    fn separate_changes(&mut self) {
        let mut seen = HashSet::new();
        let mut highest = 0;
        let mut again = Vec::new();
        for (name, part) in &self.parts {
            let xml = &part.xml;
            for node in xml.descendants(xml.root()) {
                if change_kind(xml, node).is_none() {
                    continue;
                }
                let id = xml.attr(node, "id").unwrap_or_default().into_owned();
                highest = highest.max(id.parse::<u32>().unwrap_or(0));
                if id.is_empty() || !seen.insert(id) {
                    again.push((name.clone(), node));
                }
            }
        }
        for (name, node) in again {
            highest = highest.saturating_add(1);
            if let Some(part) = self.parts.get_mut(&name) {
                part.xml.set_attr(node, "w:id", &highest.to_string());
            }
        }
    }

    /// Reads styles, numbering, theme, and settings again after they changed.
    pub fn refresh_formats(&mut self) {
        let theme = self
            .related("theme")
            .map(|n| Theme::read(self.xml(&n)))
            .unwrap_or_default();
        self.formats = Arc::new(Formats {
            styles: self
                .related("styles")
                .map(|n| Styles::read(self.xml(&n), &theme))
                .unwrap_or_default(),
            numbering: self
                .related("numbering")
                .map(|n| Numbering::read(self.xml(&n), &theme))
                .unwrap_or_default(),
            settings: self
                .related("settings")
                .map(|n| Settings::read(self.xml(&n)))
                .unwrap_or_default(),
            theme,
        });
    }

    /// Parses a part and gives its paragraphs ids.
    pub fn load(&mut self, name: &str) -> Result<(), String> {
        if self.parts.contains_key(name) {
            return Ok(());
        }
        let xml = self.package.read_xml(name)?;
        self.package.rels(name);
        let mut ids = Ids::default();
        let mut missing = Vec::new();
        for (index, node) in paragraphs(&xml).into_iter().enumerate() {
            if index >= MAX_PARAGRAPHS {
                return Err("The document has too many paragraphs.".into());
            }
            let own = xml.attr(node, "paraId").map(|v| v.to_ascii_uppercase());
            match own.filter(|id| id.len() == 8 && id.bytes().all(|b| b.is_ascii_hexdigit())) {
                Some(id) if Arc::make_mut(&mut self.used_ids).insert(id.clone()) => {
                    ids.insert(node, &id);
                }
                _ => missing.push((index, node)),
            }
        }
        for (index, node) in missing {
            ids.insert(node, &self.unused_id(&format!("{name}:{index}")));
        }
        self.parts.insert(
            name.to_owned(),
            Part {
                xml,
                ids,
                changed: false,
            },
        );
        Ok(())
    }

    fn unused_id(&mut self, seed: &str) -> String {
        let mut value = derived_id(seed);
        loop {
            let id = format!("{value:08X}");
            if Arc::make_mut(&mut self.used_ids).insert(id.clone()) {
                return id;
            }
            value = (value + 1).clamp(1, 0x7fff_fffe);
        }
    }

    /// Gives ids to paragraphs added to a part. The same edits always give the same ids.
    pub fn name_new_paragraphs(&mut self, part: &str, under: NodeId) {
        let Some(p) = self.parts.get(part) else {
            return;
        };
        let new: Vec<NodeId> = p
            .xml
            .descendants(under)
            .into_iter()
            .filter(|n| p.xml.is(*n, "p") && !p.ids.contains(*n))
            .collect();
        for node in new {
            self.next_id += 1;
            let id = self.unused_id(&format!("new:{}", self.next_id));
            if let Some(p) = self.parts.get_mut(part) {
                p.xml.set_attr(node, "w14:paraId", &id);
                p.xml.remove_attr(node, "textId");
                p.ids.insert(node, &id);
            }
        }
    }

    pub fn xml(&self, part: &str) -> &Xml {
        &self.parts[part].xml
    }

    /// The part's tree for changing. The part is written when the document is saved.
    pub fn xml_mut(&mut self, part: &str) -> &mut Xml {
        let part = self
            .parts
            .get_mut(part)
            .expect("callers name a part they loaded");
        part.changed = true;
        &mut part.xml
    }

    /// The loaded part related to the main document in this way, such as `styles`.
    pub fn related(&self, kind: &str) -> Option<String> {
        self.package
            .rels_of(&self.main)
            .iter()
            .find(|r| r.kind == kind && self.parts.contains_key(&r.target))
            .map(|r| r.target.clone())
    }

    pub fn body(&self) -> NodeId {
        let xml = self.xml(&self.main);
        xml.child(xml.root(), "body").unwrap_or(xml.root())
    }

    pub fn reader<'a>(&'a self, part: &str) -> ContentReader<'a> {
        let loaded = &self.parts[part];
        ContentReader::new(
            &self.formats,
            &loaded.xml,
            self.package.rels_of(part),
            &loaded.ids,
        )
    }

    /// Everything that is laid out on pages, except headers and footers.
    pub fn content(&self) -> Content {
        Content {
            blocks: Arc::new(self.body_blocks()),
            footnotes: Arc::new(self.notes("footnotes")),
            endnotes: Arc::new(self.notes("endnotes")),
        }
    }

    /// Roughly the memory that this version of the document needs on top of another one.
    pub fn not_shared_with(&self, other: &Self) -> usize {
        self.parts
            .iter()
            .filter_map(|(name, part)| {
                let other = other.parts.get(name)?;
                Some(part.xml.not_shared_with(&other.xml))
            })
            .sum()
    }

    pub fn body_blocks(&self) -> Vec<Block> {
        self.reader(&self.main).blocks(self.body(), None)
    }

    /// The blocks of a header, footer, or other part whose root holds paragraphs.
    pub fn part_blocks(&self, part: &str) -> Vec<Block> {
        if !self.parts.contains_key(part) {
            return Vec::new();
        }
        self.reader(part).blocks(self.xml(part).root(), None)
    }

    /// The blocks of each note or comment in a part, by id.
    pub fn notes(&self, kind: &str) -> Notes {
        let Some(part) = self.related(kind) else {
            return HashMap::new();
        };
        let xml = self.xml(&part);
        xml.elements(xml.root())
            .filter(|n| {
                !matches!(
                    xml.attr(*n, "type").as_deref(),
                    Some("separator" | "continuationSeparator" | "continuationNotice")
                )
            })
            .filter_map(|n| {
                let id = xml.attr(n, "id")?.into_owned();
                Some((id, self.reader(&part).blocks(n, None)))
            })
            .collect()
    }

    /// The part and paragraph with this id.
    pub fn find_paragraph(&self, id: &str) -> Option<(&str, NodeId)> {
        self.parts.iter().find_map(|(name, part)| {
            let node = part.ids.find(id, |node| part.xml.attached(node))?;
            Some((name.as_str(), node))
        })
    }

    pub fn sections(&self) -> Vec<Section> {
        let xml = self.xml(&self.main);
        let body = self.body();
        let mut nodes = Vec::new();
        collect_sections(xml, body, &mut nodes, 0);
        nodes.extend(xml.child(body, "sectPr").map(Some));
        if nodes.is_empty() || xml.child(body, "sectPr").is_none() {
            nodes.push(None);
        }
        let mut out: Vec<Section> = Vec::new();
        for node in nodes {
            let section = self.section(node, out.last());
            out.push(section);
        }
        out
    }

    fn section(&self, node: Option<NodeId>, before: Option<&Section>) -> Section {
        let xml = self.xml(&self.main);
        let child = |tag: &str| node.and_then(|n| xml.child(n, tag));
        let length = |tag: &str, name: &str| child(tag).and_then(|n| twips(&xml.attr(n, name)?));
        let width = length("pgSz", "w").unwrap_or(612.0).clamp(36.0, 1584.0);
        let height = length("pgSz", "h").unwrap_or(792.0).clamp(36.0, 1584.0);
        let margin = |name: &str, usual: f32| length("pgMar", name).unwrap_or(usual);
        let gutter = margin("gutter", 0.0).max(0.0);
        let (gutter_top, gutter_left) = if self.formats.settings.gutter_top {
            (gutter, 0.0)
        } else {
            (0.0, gutter)
        };
        let mut margins = [
            margin("top", 72.0).abs() + gutter_top,
            margin("left", 72.0).max(0.0) + gutter_left,
            margin("bottom", 72.0).abs(),
            margin("right", 72.0).max(0.0),
        ];
        // Leave some room for text whatever the file says.
        if margins[1] + margins[3] > width - 18.0 {
            margins[1] = 18.0f32.min(width / 4.0);
            margins[3] = margins[1];
        }
        if margins[0] + margins[2] > height - 18.0 {
            margins[0] = 18.0f32.min(height / 4.0);
            margins[2] = margins[0];
        }
        let room = width - margins[1] - margins[3];
        let cols = child("cols");
        let count = cols
            .and_then(|c| xml.attr(c, "num"))
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(1)
            .clamp(1, 45);
        let space = cols
            .and_then(|c| twips(&xml.attr(c, "space")?))
            .unwrap_or(36.0)
            .max(0.0);
        let uneven = cols
            .and_then(|c| xml.attr(c, "equalWidth"))
            .is_some_and(|v| !super::props::on(Some(&v)));
        let listed: Vec<(f32, f32)> = cols
            .filter(|_| uneven)
            .map(|c| {
                xml.all(c, "col")
                    .take(45)
                    .map(|c| {
                        let get = |name: &str| xml.attr(c, name).and_then(|v| twips(&v));
                        (
                            get("w").unwrap_or(72.0).max(10.0),
                            get("space").unwrap_or(0.0).max(0.0),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        let columns = if listed.is_empty() {
            let gaps = space * (count - 1) as f32;
            let each = ((room - gaps) / count as f32).max(10.0);
            vec![(each, space); count]
        } else {
            listed
        };
        let refs = |tag: &str, inherited: Option<&BTreeMap<Which, String>>| {
            let mut out = inherited.cloned().unwrap_or_default();
            for r in node.into_iter().flat_map(|n| xml.all(n, tag)) {
                let which = match xml.attr(r, "type").as_deref() {
                    Some("first") => Which::First,
                    Some("even") => Which::Even,
                    _ => Which::Default,
                };
                let target = xml.attr(r, "id").and_then(|id| {
                    let rels = self.package.rels_of(&self.main);
                    Some(rels.iter().find(|r| r.id == *id)?.target.clone())
                });
                if let Some(target) = target {
                    out.insert(which, target);
                }
            }
            out
        };
        let numbers = child("pgNumType");
        let borders = child("pgBorders");
        let side = |tag: &str| {
            let node = xml.child(borders?, tag)?;
            Some(border(xml, node, &self.formats.theme)).filter(Border::visible)
        };
        Section {
            node,
            start: match child("type").and_then(|t| xml.attr(t, "val")).as_deref() {
                Some("continuous") => SectionStart::Continuous,
                Some("nextColumn") => SectionStart::Column,
                Some("evenPage") => SectionStart::EvenPage,
                Some("oddPage") => SectionStart::OddPage,
                _ => SectionStart::NextPage,
            },
            width,
            height,
            margins,
            header_distance: margin("header", 36.0).max(0.0),
            footer_distance: margin("footer", 36.0).max(0.0),
            columns,
            column_line: cols
                .and_then(|c| xml.attr(c, "sep"))
                .is_some_and(|v| super::props::on(Some(&v))),
            title_page: node.and_then(|n| flag(xml, n, "titlePg")).unwrap_or(false),
            first_number: numbers
                .and_then(|n| xml.attr(n, "start"))
                .and_then(|v| v.parse().ok()),
            number_format: numbers
                .and_then(|n| xml.attr(n, "fmt"))
                .map_or_else(|| "decimal".into(), |v| v.into_owned()),
            vertical_center: child("vAlign").and_then(|v| xml.attr(v, "val")).as_deref()
                == Some("center"),
            headers: refs("headerReference", before.map(|b| &b.headers)),
            footers: refs("footerReference", before.map(|b| &b.footers)),
            borders: [side("top"), side("left"), side("bottom"), side("right")],
            borders_from_text: borders
                .and_then(|b| xml.attr(b, "offsetFrom"))
                .is_none_or(|v| &*v != "page"),
        }
    }

    /// Refuses a document that no edit can be saved in.
    pub fn check_unsigned(&self) -> Result<(), String> {
        if self.package.signed() {
            return Err(
                "This document is digitally signed, and any change would break the signature. Remove the signature in Word first."
                    .into(),
            );
        }
        Ok(())
    }

    /// Writes the document. Without edits this returns the original bytes.
    pub fn save(&mut self) -> Result<Vec<u8>, String> {
        if self.parts.values().any(|p| p.changed) {
            self.check_unsigned()?;
            self.write_ids();
        }
        for (name, part) in &mut self.parts {
            if part.changed {
                self.package.put(name, part.xml.write()?.into_bytes());
                part.changed = false;
            }
        }
        self.package.save()
    }

    /// Stores every paragraph's id in the file so that ids stay the same after an edit.
    fn write_ids(&mut self) {
        for part in self.parts.values_mut() {
            let missing: Vec<(NodeId, String)> = part
                .ids
                .iter()
                .filter(|(node, id)| {
                    part.xml.attached(*node)
                        && part
                            .xml
                            .attr(*node, "paraId")
                            .is_none_or(|own| !own.eq_ignore_ascii_case(id))
                })
                .collect();
            part.changed |= !missing.is_empty();
            for (node, id) in missing {
                part.xml.set_attr(node, "w14:paraId", &id);
            }
        }
    }
}

/// Paragraphs in document order. Fallback copies of newer content are skipped, since they repeat it.
fn paragraphs(xml: &Xml) -> Vec<NodeId> {
    let mut out = Vec::new();
    let mut stack = vec![xml.root()];
    while let Some(node) = stack.pop() {
        match xml.tag(node) {
            "mc:Fallback" => continue,
            "p" => out.push(node),
            _ => {}
        }
        stack.extend(xml.elements(node).rev());
    }
    out
}

/// Section properties of paragraphs that end a section, in order.
fn collect_sections(xml: &Xml, parent: NodeId, out: &mut Vec<Option<NodeId>>, depth: usize) {
    for node in xml.elements(parent) {
        match xml.tag(node) {
            "p" => out.extend(xml.path(node, &["pPr", "sectPr"]).map(Some)),
            "sdt" | "sdtContent" | "customXml" | "ins" if depth < 32 => {
                collect_sections(xml, node, out, depth + 1);
            }
            _ => {}
        }
    }
}
