//! A presentation as slides, each with the layout, master, and theme it inherits from.

use std::collections::HashSet;
use std::sync::Arc;

use super::emu;
use super::package::Package;
use super::theme::{Scheme, Theme};
use super::xml::{Element, XmlDoc};
use crate::pptx::MAX_PPTX_SLIDES;

/// A slide's place in the file. `id` stays the same when slides move.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlideRef {
    pub id: String,
    pub part: String,
}

/// An open presentation. Cloning is cheap because parts are shared until they change.
#[derive(Clone)]
pub struct Deck {
    pub(crate) package: Package,
    /// Usually `ppt/presentation.xml`.
    pub(crate) main: String,
}

/// A slide with everything it inherits from.
#[derive(Clone)]
pub struct Chain {
    pub part: String,
    pub slide: Arc<XmlDoc>,
    pub layout: Option<(String, Arc<XmlDoc>)>,
    pub master: Option<(String, Arc<XmlDoc>)>,
    pub scheme: Arc<Scheme>,
    pub main: Arc<XmlDoc>,
}

const FILE_KINDS: [(&str, &str); 6] = [
    (
        "pptx",
        "application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml",
    ),
    (
        "ppsx",
        "application/vnd.openxmlformats-officedocument.presentationml.slideshow.main+xml",
    ),
    (
        "potx",
        "application/vnd.openxmlformats-officedocument.presentationml.template.main+xml",
    ),
    (
        "pptm",
        "application/vnd.ms-powerpoint.presentation.macroEnabled.main+xml",
    ),
    (
        "ppsm",
        "application/vnd.ms-powerpoint.slideshow.macroEnabled.main+xml",
    ),
    (
        "potm",
        "application/vnd.ms-powerpoint.template.macroEnabled.main+xml",
    ),
];

impl Deck {
    pub fn open(bytes: &[u8]) -> Result<Self, String> {
        Self::of(Package::open(bytes)?)
    }

    pub(super) fn of(package: Package) -> Result<Self, String> {
        let main = package
            .related("", "officeDocument")
            .unwrap_or_else(|| "ppt/presentation.xml".into());
        let deck = Self { package, main };
        if !deck.main_xml()?.root.is("presentation") {
            return Err("This is not a PowerPoint file.".into());
        }
        Ok(deck)
    }

    /// The deck as a file.
    pub fn save(&self) -> Result<Vec<u8>, String> {
        self.package.save()
    }

    /// Marks the deck as the kind of file that `name` ends with, such as a template or a show.
    pub fn set_file_kind(&mut self, name: &str) -> Result<(), String> {
        let extension = name.rsplit('.').next().unwrap_or_default().to_lowercase();
        if let Some(new) = super::new_extension(&extension) {
            return Err(format!(
                "Presentations are not saved in the old .{extension} format. Use a name that ends in .{new}."
            ));
        }
        let kind = FILE_KINDS
            .iter()
            .find(|(own, _)| *own == extension)
            .ok_or("Presentations end in .pptx, .pptm, .ppsx, .ppsm, .potx, or .potm.")?
            .1;
        let main = self.main.clone();
        // A file may allow macros and have none. It stays what it is.
        if self.package.content_type(&main).as_deref() == Some(kind) {
            return Ok(());
        }
        let has_macros = self.package.has("ppt/vbaProject.bin");
        if has_macros != extension.ends_with('m') {
            return Err(if has_macros {
                "This deck has macros. Use a name that ends in .pptm, .ppsm, or .potm.".into()
            } else {
                "This deck has no macros. Use a name that ends in .pptx, .ppsx, or .potx.".into()
            });
        }
        self.package.set_content_type(&main, kind)
    }

    pub fn main_xml(&self) -> Result<Arc<XmlDoc>, String> {
        self.package.xml(&self.main)
    }

    pub fn slides(&self) -> Result<Vec<SlideRef>, String> {
        let doc = self.main_xml()?;
        let rels = self.package.rels(&self.main);
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for e in doc
            .root
            .child("sldIdLst")
            .into_iter()
            .flat_map(|l| l.named("sldId"))
        {
            let Some(rel) = e
                .prefixed("id")
                .and_then(|id| rels.iter().find(|r| r.id == id))
            else {
                continue;
            };
            if rel.external || !self.package.has(&rel.target) || !seen.insert(rel.target.clone()) {
                continue;
            }
            if out.len() >= MAX_PPTX_SLIDES {
                return Err(format!(
                    "The presentation has more than {MAX_PPTX_SLIDES} slides."
                ));
            }
            out.push(SlideRef {
                id: format!("s{}", e.attr("id").unwrap_or(&rel.id)),
                part: rel.target.clone(),
            });
        }
        Ok(out)
    }

    /// Slide width and height in points.
    pub fn size(&self) -> (f32, f32) {
        let side = |e: &Element, name| e.attr(name).map(emu).filter(|v| *v >= 1.0);
        self.main_xml()
            .ok()
            .and_then(|doc| {
                let size = doc.root.child("sldSz")?;
                Some((side(size, "cx")?.min(4032.0), side(size, "cy")?.min(4032.0)))
            })
            .unwrap_or((720.0, 540.0))
    }

    /// The number shown on the first slide.
    pub fn first_number(&self) -> usize {
        self.main_xml()
            .ok()
            .and_then(|doc| doc.root.attr("firstSlideNum")?.parse().ok())
            .unwrap_or(1)
    }

    pub fn theme_of(&self, part: &str) -> Arc<Theme> {
        let doc = self
            .package
            .related(part, "theme")
            .and_then(|t| self.package.xml(&t).ok());
        Arc::new(doc.map(Theme::read).unwrap_or_default())
    }

    pub fn speaker_notes(&self, part: &str) -> String {
        let doc = self
            .package
            .related(part, "notesSlide")
            .and_then(|notes| self.package.xml(&notes).ok());
        let Some(doc) = doc else {
            return String::new();
        };
        let mut out = String::new();
        if let Some(tree) = shape_tree(&doc) {
            for shape in tree.named("sp") {
                if Placeholder::of(shape).is_some_and(|p| p.kind == "body")
                    && let Some(body) = shape.child("txBody")
                {
                    out = body_text(body);
                }
            }
        }
        out
    }

    /// Resolves what `part` (a slide, layout, or master) inherits from.
    pub fn chain(&self, part: &str) -> Result<Chain, String> {
        let slide = self.package.xml(part)?;
        let linked = |owner: &str, kind: &str| {
            let target = self.package.related(owner, kind)?;
            Some((target.clone(), self.package.xml(&target).ok()?))
        };
        let (layout, master) = match slide.root.local() {
            "sldMaster" => (None, None),
            "sldLayout" => (None, linked(part, "slideMaster")),
            _ => {
                let layout = linked(part, "slideLayout");
                let master = layout
                    .as_ref()
                    .and_then(|(name, _)| linked(name, "slideMaster"));
                (layout, master)
            }
        };
        let owner = master.as_ref().map_or(part, |(name, _)| name.as_str());
        let mut theme = self.theme_of(owner);
        if let Some(over) = self
            .package
            .related(part, "themeOverride")
            .and_then(|t| self.package.xml(&t).ok())
        {
            let over_theme = Theme::read(over.clone());
            let mut merged = (*theme).clone();
            if over.root.child("clrScheme").is_some() {
                merged.colors = over_theme.colors;
            }
            if over.root.child("fontScheme").is_some() {
                merged.major = over_theme.major;
                merged.minor = over_theme.minor;
            }
            theme = Arc::new(merged);
        }
        fn mapping(doc: &XmlDoc) -> Option<&Element> {
            doc.root.path(&["clrMapOvr", "overrideClrMapping"])
        }
        let map = mapping(&slide)
            .or_else(|| layout.as_ref().and_then(|(_, doc)| mapping(doc)))
            .or_else(|| {
                let doc = master.as_ref().map_or(&slide, |(_, doc)| doc);
                doc.root.child("clrMap")
            })
            .cloned();
        Ok(Chain {
            part: part.to_owned(),
            slide,
            layout,
            master,
            scheme: Arc::new(Scheme::new(theme, map.as_ref())),
            main: self.main_xml()?,
        })
    }

    /// Every layout with its part and name, master by master.
    pub fn layouts(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        let Ok(doc) = self.main_xml() else {
            return out;
        };
        let related = |owner: &str, root: &Element, list: &str| {
            let rels = self.package.rels(owner);
            root.child(list)
                .into_iter()
                .flat_map(|l| l.elements())
                .filter_map(|e| {
                    let id = e.prefixed("id")?;
                    let rel = rels.iter().find(|r| r.id == id && !r.external)?;
                    self.package.has(&rel.target).then(|| rel.target.clone())
                })
                .collect::<Vec<_>>()
        };
        for master in related(&self.main, &doc.root, "sldMasterIdLst") {
            let Ok(master_doc) = self.package.xml(&master) else {
                continue;
            };
            for layout in related(&master, &master_doc.root, "sldLayoutIdLst") {
                let name = self
                    .package
                    .xml(&layout)
                    .ok()
                    .and_then(|d| Some(d.root.child("cSld")?.attr("name")?.to_owned()))
                    .unwrap_or_else(|| "Untitled layout".into());
                out.push((layout, name));
            }
        }
        out
    }
}

/// A placeholder's role and number, from `p:ph`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placeholder {
    pub kind: String,
    pub index: String,
}

impl Placeholder {
    pub fn of(shape: &Element) -> Option<Self> {
        let ph = non_visual(shape)?.child("nvPr")?.child("ph")?;
        Some(Self {
            kind: ph.attr("type").unwrap_or("obj").to_owned(),
            index: ph.attr("idx").unwrap_or("0").to_owned(),
        })
    }

    pub fn is_title(&self) -> bool {
        matches!(self.kind.as_str(), "title" | "ctrTitle")
    }

    /// Which master placeholder and text style this one follows.
    pub fn master_kind(&self) -> &str {
        match self.kind.as_str() {
            "title" | "ctrTitle" => "title",
            "dt" | "ftr" | "sldNum" | "hdr" => &self.kind,
            _ => "body",
        }
    }
}

/// The `p:nvSpPr` (or similar) child that names a shape.
pub fn non_visual(shape: &Element) -> Option<&Element> {
    shape
        .elements()
        .find(|e| e.local().starts_with("nv") && e.local().ends_with("Pr"))
}

pub fn shape_tree(doc: &XmlDoc) -> Option<&Element> {
    doc.root.path(&["cSld", "spTree"])
}

fn find_placeholder(
    doc: &XmlDoc,
    wanted: impl Fn(&Placeholder) -> bool + Copy,
) -> Option<&Element> {
    fn search(tree: &Element, wanted: impl Fn(&Placeholder) -> bool + Copy) -> Option<&Element> {
        tree.elements().find_map(|e| {
            if e.is("grpSp") {
                return search(e, wanted);
            }
            Placeholder::of(e).filter(|p| wanted(p)).map(|_| e)
        })
    }
    search(shape_tree(doc)?, wanted)
}

impl Chain {
    /// The layout and master shapes a placeholder inherits from, nearest first.
    pub fn parents(&self, placeholder: &Placeholder) -> Vec<&Element> {
        let parents = self.parents_in(placeholder);
        parents.into_iter().map(|(_, e)| e).collect()
    }

    /// The same, each with the part it is in.
    pub fn parents_in(&self, placeholder: &Placeholder) -> Vec<(&str, &Element)> {
        let mut out = Vec::new();
        let from_layout = self.layout.as_ref().and_then(|(part, doc)| {
            let found = find_placeholder(doc, |p| {
                p.index == placeholder.index
                    && (p.kind == placeholder.kind || p.index != "0" || placeholder.kind == "obj")
            })
            .or_else(|| {
                find_placeholder(doc, |p| {
                    p.master_kind() == placeholder.master_kind()
                        && (placeholder.master_kind() != "body" || p.kind == placeholder.kind)
                })
            });
            Some((part.as_str(), found?))
        });
        // The layout may give the placeholder a more exact role than the slide does.
        let role = from_layout
            .and_then(|(_, e)| Placeholder::of(e))
            .unwrap_or_else(|| placeholder.clone());
        out.extend(from_layout);
        if let Some((part, doc)) = &self.master {
            let found = find_placeholder(doc, |p| p.master_kind() == role.master_kind());
            out.extend(found.map(|e| (part.as_str(), e)));
        }
        out
    }

    /// The master's text style for a placeholder, with the part it is in.
    pub fn text_style(&self, placeholder: &Placeholder) -> Option<(&str, &Element)> {
        let (part, doc) = match &self.master {
            Some((part, doc)) => (part, doc),
            None => (&self.part, &self.slide),
        };
        let name = match placeholder.master_kind() {
            "title" => "titleStyle",
            "body" => "bodyStyle",
            _ => "otherStyle",
        };
        Some((part, doc.root.path(&["txStyles", name])?))
    }

    /// The layout's name.
    pub fn layout_name(&self) -> Option<&str> {
        self.layout.as_ref()?.1.root.child("cSld")?.attr("name")
    }
}

/// A paragraph's text. Line breaks inside it become new lines.
pub fn paragraph_text(p: &Element) -> String {
    let mut out = String::new();
    for e in p.elements() {
        match e.local() {
            "br" => out.push('\n'),
            "r" | "fld" => out.push_str(&e.child("t").map(Element::text).unwrap_or_default()),
            _ => {}
        }
    }
    out
}

/// A text body's paragraphs, one per line.
pub fn body_text(body: &Element) -> String {
    let lines: Vec<String> = body.named("p").map(paragraph_text).collect();
    lines.join("\n")
}

/// The text of every shape that has any, in drawing order. The stored text of a slide number is
/// not what the slide shows.
pub fn slide_text(doc: &XmlDoc) -> Vec<String> {
    shape_tree(doc).map(tree_text).unwrap_or_default()
}

/// The same for a list of shapes.
pub fn tree_text(tree: &Element) -> Vec<String> {
    text_without(tree, &["sldNum"])
}

/// The text of the shapes that are not one of the `skipped` placeholders.
fn text_without(tree: &Element, skipped: &[&str]) -> Vec<String> {
    fn collect(tree: &Element, skipped: &[&str], depth: usize, out: &mut Vec<String>) {
        if depth > 32 {
            return;
        }
        for e in tree.elements() {
            match e.local() {
                "grpSp" => collect(e, skipped, depth + 1, out),
                "sp" if Placeholder::of(e).is_some_and(|p| skipped.contains(&p.kind.as_str())) => {}
                "sp" | "cxnSp" => out.extend(e.child("txBody").map(body_text)),
                "graphicFrame" => {
                    let table = e.path(&["graphic", "graphicData", "tbl"]);
                    for row in table.into_iter().flat_map(|t| t.named("tr")) {
                        let cells: Vec<String> = row
                            .named("tc")
                            .map(|c| c.child("txBody").map(body_text).unwrap_or_default())
                            .map(|text| text.replace('\n', " "))
                            .collect();
                        out.push(cells.join(" | "));
                    }
                }
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    collect(tree, skipped, 0, &mut out);
    out.retain(|text| !text.trim().is_empty());
    out
}

/// The slide's title, or its first text when it has no title. Footers do not tell slides apart.
pub fn slide_title(doc: &XmlDoc) -> Option<String> {
    let title = find_placeholder(doc, Placeholder::is_title)
        .and_then(|e| e.child("txBody"))
        .map(body_text)
        .filter(|t| !t.trim().is_empty());
    title.or_else(|| {
        let own = text_without(shape_tree(doc)?, &["sldNum", "dt", "ftr", "hdr"]);
        own.into_iter().next()
    })
}
