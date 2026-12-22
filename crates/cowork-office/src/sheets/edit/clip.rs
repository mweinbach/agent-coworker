//! Charts, pictures, and shapes on their way to another place, together with all that belongs to
//! them.

use std::collections::HashMap;
use std::path::Path;

use data_encoding::BASE64;
use serde::{Deserialize, Serialize};

use super::chart;
use super::drawings::{self, Place};
use super::objects::{CHART_SPACE, DRAWING_MAIN, EMU_PER_POINT};
use super::{Editor, element};
use crate::render::image::{ImageData, picture_type};
use crate::render::{RasterPage, encode_png};
use crate::sheets::formula::token::{Tok, tokenize};
use crate::sheets::layout::{Metrics, drawing_rect};
use crate::sheets::model::{Area, Workbook};
use crate::sheets::package::{NewLink, Package, RELATIONSHIPS};
use crate::sheets::xml::{Document, Element, local};

const MAX_PARTS: usize = 64;
/// A chart, its shapes, and their pictures are three levels.
const MAX_DEPTH: usize = 5;
const MAX_BYTES: usize = 64 * 1024 * 1024;
const MAX_LINKS: usize = 500;
/// How far a copy without a place of its own is from the original, in points.
const STEP: f64 = 12.0;
/// Pictures already in the workbook that a new one is compared with.
const MAX_COMPARED: usize = 200;
/// The folders with parts that belong to one drawing alone.
const FOLDERS: &[&str] = &[
    "xl/charts/",
    "xl/media/",
    "xl/drawings/",
    "xl/embeddings/",
    "xl/ink/",
];

/// One drawing, taken out of its workbook.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DrawingClip {
    pub name: String,
    /// The entry of the drawing part, with the namespaces it uses.
    anchor: String,
    /// In points.
    width: f64,
    height: f64,
    links: Vec<Link>,
    parts: Vec<Part>,
    /// The workbook that its formulas are about, when that is another one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source: Option<Source>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Source {
    /// How the new workbook finds it: a file name, or an address that starts with file:///.
    address: String,
    sheets: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Link {
    id: String,
    kind: String,
    target: Target,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Target {
    /// A place in the list of parts.
    Part(usize),
    Outside(String),
    /// A part that stays where it is, for a copy within the workbook.
    #[serde(skip)]
    Same(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Part {
    name: String,
    content_type: String,
    #[serde(with = "base64")]
    data: Vec<u8>,
    links: Vec<Link>,
}

mod base64 {
    use super::{BASE64, Deserialize};

    pub fn serialize<S: serde::Serializer>(data: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&BASE64.encode(data))
    }

    pub fn deserialize<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let text = String::deserialize(d)?;
        BASE64
            .decode(text.as_bytes())
            .map_err(|_| serde::de::Error::custom("not valid base64"))
    }
}

/// Which drawing of a sheet is meant.
pub struct Which<'a> {
    pub sheet: usize,
    pub name: &'a str,
    /// Among those of the same name, from 1.
    pub nth: Option<usize>,
}

/// Collects the parts below a drawing.
struct Collector<'a, 'b> {
    package: &'a mut Package<'b>,
    /// Pictures are not copied when both places are in one workbook.
    shares_pictures: bool,
    parts: Vec<Part>,
    known: HashMap<String, usize>,
    bytes: usize,
}

impl Collector<'_, '_> {
    /// The links of a part. `wanted` says which ones are needed.
    fn links(
        &mut self,
        owner: &str,
        wanted: impl Fn(&str) -> bool,
        depth: usize,
    ) -> Result<Vec<Link>, String> {
        let mut links = Vec::new();
        for link in self.package.relationships(owner)? {
            if !wanted(&link.id) {
                continue;
            }
            if links.len() >= MAX_LINKS {
                return Err("It has too many parts to copy.".into());
            }
            let target = if link.external {
                Target::Outside(link.target)
            } else if self.shares_pictures && link.kind == "image" {
                Target::Same(link.target)
            } else {
                Target::Part(self.part(&link.target, depth + 1)?)
            };
            links.push(Link {
                id: link.id,
                kind: link.full_kind,
                target,
            });
        }
        Ok(links)
    }

    fn part(&mut self, name: &str, depth: usize) -> Result<usize, String> {
        if let Some(index) = self.known.get(name) {
            return Ok(*index);
        }
        if self.parts.len() >= MAX_PARTS || depth > MAX_DEPTH {
            return Err("It has too many parts to copy.".into());
        }
        if !FOLDERS.iter().any(|f| name.starts_with(f)) {
            return Err("This kind of object cannot be copied here yet.".into());
        }
        let data = self
            .package
            .bytes(name)?
            .ok_or_else(|| format!("The file is missing its part {name}."))?;
        self.bytes += data.len();
        if self.bytes > MAX_BYTES {
            return Err("It is too large to copy.".into());
        }
        let index = self.parts.len();
        self.known.insert(name.to_owned(), index);
        self.parts.push(Part {
            name: name.to_owned(),
            content_type: self.package.content_type(name)?.unwrap_or_default(),
            data,
            links: Vec::new(),
        });
        self.parts[index].links = self.links(name, |_| true, depth)?;
        Ok(index)
    }
}

/// Objects that need more than their entry in the drawing.
fn check_kind(anchor: &Element) -> Result<(), String> {
    let mut problem = None;
    anchor.walk(&mut |e| {
        problem = problem.or(match e.local() {
            "relIds" => Some("Diagrams cannot be copied here yet."),
            "slicer" | "timeslicer" => Some("Slicers cannot be copied here yet."),
            "compatExt" => Some("Form controls cannot be copied here yet."),
            _ => None,
        });
    });
    problem.map_or(Ok(()), |p| Err(p.into()))
}

/// The attributes that name a relationship, whatever prefix they have.
fn is_link(name: &str) -> bool {
    name.contains(':') && !name.starts_with("xmlns:")
}

/// The entry with the namespaces that it takes from the parts around it.
fn standalone(entry: &Element, root: &Element) -> Element {
    let mut used = Vec::new();
    entry.walk(&mut |e| {
        let own = e.prefix().trim_end_matches(':').to_owned();
        used.push(own);
        for (name, value) in e.attrs() {
            if let Some((prefix, _)) = name.split_once(':') {
                used.push(prefix.to_owned());
            }
            if name == "Requires" {
                used.extend(value.split_whitespace().map(str::to_owned));
            }
        }
    });
    let mut entry = entry.clone();
    for (name, value) in root.attrs() {
        let prefix = match name {
            "xmlns" => "",
            name => name.strip_prefix("xmlns:").unwrap_or("-"),
        };
        if used.iter().any(|u| u == prefix) && entry.attr(name).is_none() {
            entry.set_attr(name, &value);
        }
    }
    let ignorable = root.attrs().find(|(name, _)| local(name) == "Ignorable");
    if let Some((name, value)) = ignorable {
        let value = value.split_whitespace();
        let value: Vec<&str> = value.filter(|p| used.iter().any(|u| u == p)).collect();
        if !value.is_empty() {
            let prefix = format!("xmlns:{}", name.split(':').next().unwrap_or_default());
            if let Some(space) = root.attr(&prefix) {
                entry.set_attr(&prefix, &space);
                entry.set_attr(name, &value.join(" "));
            }
        }
    }
    entry
}

impl DrawingClip {
    /// Takes a copy of a drawing out of a workbook that was read already.
    pub fn read(bytes: &[u8], book: &Workbook, which: &Which<'_>) -> Result<Self, String> {
        let mut package = Package::open(bytes)?;
        Self::take(&mut package, book, which, false)
    }

    fn take(
        package: &mut Package<'_>,
        book: &Workbook,
        which: &Which<'_>,
        shares_pictures: bool,
    ) -> Result<Self, String> {
        let sheet = &book.sheets[which.sheet];
        let found = drawings::find(package, &sheet.part, which.name, which.nth)?;
        let doc = package.document(&found.part)?;
        let doc = doc.ok_or("The drawing is missing.")?;
        let entry = doc.root.elements().nth(found.index);
        let entry = entry.ok_or("The drawing is missing.")?;
        check_kind(entry)?;
        let anchor = crate::sheets::drawings::read_anchor(entry);
        let (_, _, width, height) = drawing_rect(&Metrics::new(book, sheet), &anchor);
        let mut ids = Vec::new();
        entry.walk(&mut |e| {
            ids.extend(e.attrs().filter(|(name, _)| is_link(name)).map(|(_, v)| v));
        });
        let mut collector = Collector {
            package,
            shares_pictures,
            parts: Vec::new(),
            known: HashMap::new(),
            bytes: 0,
        };
        let links = collector.links(&found.part, |id| ids.iter().any(|i| i == id), 0)?;
        Ok(Self {
            name: which.name.to_owned(),
            anchor: standalone(entry, &doc.root).to_xml(),
            width,
            height,
            links,
            parts: collector.parts,
            source: None,
        })
    }

    /// Says where the drawing comes from, for a workbook in another file. Its formulas lead back
    /// there. `address` is a file name, or a full address that starts with file:///, and `sheets`
    /// has the names of all its sheets.
    pub fn from_file(mut self, address: &str, sheets: Vec<String>) -> Self {
        self.source = Some(Source {
            address: address.to_owned(),
            sheets,
        });
        self
    }

    /// Whether it shows values from cells, which another workbook gets through a link.
    pub fn has_formulas(&self) -> bool {
        let charts = self.parts.iter().filter(|p| is_chart(&p.content_type));
        charts.into_iter().any(|p| {
            let text = String::from_utf8_lossy(&p.data);
            text.contains(":f>") || text.contains("<f>")
        })
    }

    /// Clips can come from outside, so nothing in them is taken for granted.
    fn check(&self) -> Result<(), String> {
        let lists = || std::iter::once(&self.links).chain(self.parts.iter().map(|p| &p.links));
        let is_word = |text: &str| {
            !text.is_empty() && text.len() <= 200 && text.bytes().all(|b| b.is_ascii_graphic())
        };
        let has_bad_link = lists().flatten().any(|link| {
            !is_word(&link.id)
                || !is_word(&link.kind)
                || match &link.target {
                    Target::Part(index) => *index >= self.parts.len(),
                    Target::Outside(address) => address.len() > 5_000,
                    Target::Same(_) => false,
                }
        });
        let has_bad_part = self.parts.iter().any(|part| {
            !is_word(&part.name)
                || !FOLDERS.iter().any(|f| part.name.starts_with(f))
                || part.name.contains("..")
                || !is_word(&part.content_type)
        });
        let size: usize = self.parts.iter().map(|p| p.data.len()).sum();
        let is_size = |v: f64| (0.0..=1e6).contains(&v);
        if self.parts.len() > MAX_PARTS
            || lists().any(|l| l.len() > MAX_LINKS)
            || size > MAX_BYTES
            || !is_size(self.width)
            || !is_size(self.height)
            || has_bad_link
            || has_bad_part
        {
            return Err("What was copied cannot be read.".into());
        }
        Ok(())
    }
}

fn is_chart(content_type: &str) -> bool {
    content_type.ends_with("drawingml.chart+xml")
}

/// A formula that looks up its cells in another workbook, the one with this number. None when it
/// has something that is not a cell of a sheet there.
fn in_book(formula: &str, number: usize) -> Option<String> {
    let mut out = String::new();
    for token in tokenize(formula).ok()? {
        let text = &formula[token.span.clone()];
        match &token.tok {
            Tok::Reference(Some(prefix), _) | Tok::Name(Some(prefix), _) => {
                if prefix.external || prefix.last.is_some() {
                    return None;
                }
                let (_, cells) = text.rsplit_once('!')?;
                let name = super::quote_sheet(&prefix.name);
                out.push_str(&match name.strip_prefix('\'') {
                    Some(rest) => format!("'[{number}]{rest}!{cells}"),
                    None => format!("[{number}]{name}!{cells}"),
                });
            }
            Tok::Space | Tok::Comma | Tok::Open | Tok::Close => out.push_str(text),
            _ => return None,
        }
    }
    Some(out)
}

/// Leads the formulas of a chart to another workbook. What cannot be looked up there keeps only
/// its values.
fn lead_to(e: &mut Element, number: usize, in_title: bool) {
    let mut plain = None;
    let in_title_below = e.local() == "title";
    for child in e.elements_mut() {
        if !matches!(child.local(), "strRef" | "numRef" | "multiLvlStrRef") {
            lead_to(child, number, in_title_below);
            continue;
        }
        let formula = child.child("f").map(Element::text).unwrap_or_default();
        match (in_book(&formula, number), child.child_mut("f")) {
            (Some(formula), Some(f)) => f.set_text(&formula),
            _ => plain = Some(values_of(child)),
        }
    }
    let Some(values) = plain else { return };
    e.children.clear();
    if e.local() != "tx" {
        e.push(values);
        return;
    }
    // A name is one text and not a list.
    let points = values.all("pt").filter_map(|p| p.child("v"));
    let text = points.map(Element::text).collect::<Vec<_>>().join(" ");
    let content = if in_title {
        chart::rich(&text, 1400, true, false)
            .with("xmlns:c", CHART_SPACE)
            .with("xmlns:a", DRAWING_MAIN)
    } else {
        element(e.prefix(), "v").with_text(&text)
    };
    e.push(content);
}

/// The stored values of a reference as a list that stands on its own.
fn values_of(e: &Element) -> Element {
    let is_number = e.local() == "numRef";
    let mut list = element(e.prefix(), if is_number { "numLit" } else { "strLit" });
    let cache = ["numCache", "strCache", "multiLvlStrCache"];
    let Some(cache) = cache.iter().find_map(|c| e.child(c)) else {
        return list.with_child(element(e.prefix(), "ptCount").with("val", 0));
    };
    for part in cache.elements().filter(|c| c.local() != "extLst") {
        match part.local() {
            // The innermost of several levels of labels comes first.
            "lvl" if list.child("pt").is_none() => {
                part.all("pt").for_each(|p| list.push(p.clone()))
            }
            "lvl" => {}
            _ => list.push(part.clone()),
        }
    }
    list
}

/// A drawing of a chart in another workbook does not have the pivot table or the macros of its own.
fn leave_book(root: &mut Element) {
    root.remove_all("pivotSource");
    root.walk_mut(&mut |e| {
        for name in ["macro", "textlink"] {
            if e.attr(name).is_some() {
                e.set_attr(name, "");
            }
        }
    });
}

/// "Chart 1" without its number.
fn stem(name: &str) -> &str {
    let stem = name.trim_end_matches(|c: char| c.is_ascii_digit());
    match stem.strip_suffix(' ') {
        Some(stem) if stem.len() + 1 < name.len() => stem,
        _ => name,
    }
}

impl Editor<'_> {
    pub fn copy_drawing(
        &mut self,
        sheet: &Option<String>,
        name: &str,
        nth: Option<usize>,
        to: &Option<String>,
        by: (Option<f64>, Option<f64>),
    ) -> Result<String, String> {
        let sheet = self.sheet(sheet)?;
        let book = self.file.read()?;
        let which = Which { sheet, name, nth };
        let clip = DrawingClip::take(&mut self.file.package, &book, &which, true)?;
        let (target, at) = match to {
            Some(to) => {
                let own = Some(self.sheet_name(sheet).to_owned());
                let (target, area) = self.place(to, &own)?;
                (target, Some((area.top, area.left)))
            }
            None => (sheet, None),
        };
        let metrics = Metrics::new(&book, &book.sheets[target]);
        let (x, y) = match at {
            Some((row, col)) => (metrics.x(col), metrics.y(row)),
            None => {
                let found =
                    drawings::find(&mut self.file.package, &book.sheets[sheet].part, name, nth)?;
                let doc = self.document(&found.part)?;
                let entry = doc.root.elements().nth(found.index);
                let entry = entry.ok_or("The drawing is missing.")?;
                let anchor = crate::sheets::drawings::read_anchor(entry);
                let (x, y, _, _) = drawing_rect(&metrics, &anchor);
                (x + STEP, y + STEP)
            }
        };
        let place = (x + by.0.unwrap_or(0.0), y + by.1.unwrap_or(0.0));
        let new = self.paste(target, &metrics, &clip, place)?;
        let at = Area::cell(metrics.row_at(place.1), metrics.col_at(place.0));
        Ok(format!(
            "Copied \"{name}\" to {} as \"{new}\".",
            self.name_of(target, at)
        ))
    }

    pub fn paste_drawing(
        &mut self,
        sheet: &Option<String>,
        at: &str,
        by: (Option<f64>, Option<f64>),
        clip: &DrawingClip,
    ) -> Result<String, String> {
        clip.check()?;
        let (sheet, metrics, place) = self.spot(sheet, at, by)?;
        let mut clip = clip.clone();
        let mut note = String::new();
        if let Some(source) = clip.source.take() {
            self.lead_back(&mut clip, &source)?;
            if clip.has_formulas() {
                note = format!(
                    " Its values stay in {}. It shows the ones from now until Excel updates the link.",
                    file_name(&source.address)
                );
            }
        }
        let new = self.paste(sheet, &metrics, &clip, place)?;
        let at = Area::cell(metrics.row_at(place.1), metrics.col_at(place.0));
        Ok(format!(
            "Added \"{new}\" at {}.{note}",
            self.name_of(sheet, at)
        ))
    }

    /// The sheet and the point on it that an operation names.
    fn spot(
        &mut self,
        sheet: &Option<String>,
        at: &str,
        (dx, dy): (Option<f64>, Option<f64>),
    ) -> Result<(usize, Metrics, (f64, f64)), String> {
        let (sheet, area) = self.place(at, sheet)?;
        let book = self.file.read()?;
        let metrics = Metrics::new(&book, &book.sheets[sheet]);
        let x = metrics.x(area.left) + dx.unwrap_or(0.0);
        let y = metrics.y(area.top) + dy.unwrap_or(0.0);
        Ok((sheet, metrics, (x, y)))
    }

    pub fn add_picture(&mut self, action: &super::ops::Action) -> Result<String, String> {
        let super::ops::Action::AddPicture {
            sheet,
            at,
            dx,
            dy,
            width,
            height,
            name,
            alt_text,
            data,
            path: _,
        } = action
        else {
            return Err("This is not a picture.".into());
        };
        let data = data
            .as_ref()
            .ok_or("Give the picture's file in \"path\".")?;
        let bytes = BASE64
            .decode(data.trim().as_bytes())
            .map_err(|_| "\"data\" is not valid base64.")?;
        if bytes.len() > MAX_BYTES {
            return Err("The picture is too large.".into());
        }
        let image =
            ImageData::decode(&bytes).map_err(|e| format!("The picture cannot be used: {e}"))?;
        let (bytes, (extension, content_type)) = match picture_type(&bytes) {
            Some(kind) => (bytes, kind),
            // Excel cannot show this one, such as WebP, so it gets the same picture as PNG.
            None => {
                let page = RasterPage {
                    width: image.width,
                    height: image.height,
                    rgba: image.rgba,
                };
                (encode_png(&page)?, ("png", "image/png"))
            }
        };
        let (width, height) = drawings::picture_size(
            (f64::from(image.width), f64::from(image.height)),
            (*width, *height),
        )?;
        let (sheet, metrics, place) = self.spot(sheet, at, (*dx, *dy))?;
        let label = name.as_deref().map(str::trim).filter(|n| !n.is_empty());
        let mut look = element("xdr:", "cNvPr")
            .with("id", 1)
            .with("name", label.unwrap_or("Picture 1"));
        if let Some(text) = alt_text {
            look.set_attr("descr", text);
        }
        let e = |name: &str| element("xdr:", name);
        let a = |name: &str| element("a:", name);
        let emu = |points: f64| (points * EMU_PER_POINT).round() as i64;
        let locks = a("picLocks").with("noChangeAspect", 1);
        let picture = e("pic")
            .with_child(
                e("nvPicPr")
                    .with_child(look)
                    .with_child(e("cNvPicPr").with_child(locks)),
            )
            .with_child(
                e("blipFill")
                    .with_child(a("blip").with("r:embed", "rId1"))
                    .with_child(a("stretch").with_child(a("fillRect"))),
            )
            .with_child(
                e("spPr")
                    .with_child(
                        a("xfrm")
                            .with_child(a("off").with("x", 0).with("y", 0))
                            .with_child(a("ext").with("cx", emu(width)).with("cy", emu(height))),
                    )
                    .with_child(a("prstGeom").with("prst", "rect").with_child(a("avLst"))),
            );
        let clip = DrawingClip {
            name: label.unwrap_or("Picture 1").to_owned(),
            anchor: drawings::new_anchor(picture, (0, 0), (0.0, 0.0), (width, height))
                .with("xmlns:r", RELATIONSHIPS)
                .to_xml(),
            width,
            height,
            links: vec![Link {
                id: "rId1".into(),
                kind: format!("{RELATIONSHIPS}/image"),
                target: Target::Part(0),
            }],
            parts: vec![Part {
                name: format!("xl/media/image1.{extension}"),
                content_type: content_type.into(),
                data: bytes,
                links: Vec::new(),
            }],
            source: None,
        };
        let new = self.paste(sheet, &metrics, &clip, place)?;
        let at = Area::cell(metrics.row_at(place.1), metrics.col_at(place.0));
        Ok(format!("Added \"{new}\" at {}.", self.name_of(sheet, at)))
    }

    /// Puts a copy on a sheet and returns the name it got.
    fn paste(
        &mut self,
        sheet: usize,
        metrics: &Metrics,
        clip: &DrawingClip,
        (x, y): (f64, f64),
    ) -> Result<String, String> {
        const UNREADABLE: &str = "What was copied cannot be read.";
        self.xml(sheet)?;
        let mut anchor = Document::parse(&clip.anchor).map_err(|_| UNREADABLE)?.root;
        if !anchor.local().ends_with("Anchor") {
            return Err(UNREADABLE.into());
        }
        let names = self.store_parts(&clip.parts)?;
        let target = |link: &Link| {
            let (target, external) = match &link.target {
                Target::Part(index) => (&names[*index], false),
                Target::Same(part) => (part, false),
                Target::Outside(address) => (address, true),
            };
            NewLink {
                id: link.id.clone(),
                kind: link.kind.clone(),
                target: target.clone(),
                external,
            }
        };
        for (part, name) in clip.parts.iter().zip(&names) {
            if !part.links.is_empty() {
                let links = part.links.iter().map(target).collect::<Vec<_>>();
                self.file.package.set_relationships(name, &links);
            }
        }
        let drawing = self.drawing_part(sheet)?;
        let mut ids = HashMap::new();
        for link in clip.links.iter().map(target) {
            let package = &mut self.file.package;
            let id = if link.external {
                package.add_external_link(&drawing, &link.kind, &link.target)?
            } else {
                package.add_relationship(&drawing, &link.kind, &link.target)?
            };
            ids.insert(link.id, id);
        }
        let mut doc = self.document(&drawing)?;
        let name = drawings::number(&mut anchor, &doc.root, stem(&clip.name), &clip.name);
        anchor.walk_mut(&mut |e| {
            let links = e.attrs().filter(|(name, _)| is_link(name));
            let new = links.filter_map(|(name, id)| Some((name.to_owned(), ids.get(&id)?)));
            let new: Vec<(String, &String)> = new.collect();
            new.into_iter().for_each(|(name, id)| e.set_attr(&name, id));
        });
        let place = Place {
            x: x.max(0.0),
            y: y.max(0.0),
            width: clip.width,
            height: clip.height,
        };
        drawings::put(&mut anchor, metrics, &place, true);
        doc.root.push(anchor);
        self.file.package.set(&drawing, doc.to_xml());
        Ok(name)
    }

    /// Adds the parts under free names. Pictures that are in the workbook already are used again.
    fn store_parts(&mut self, parts: &[Part]) -> Result<Vec<String>, String> {
        let mut names = Vec::new();
        for part in parts {
            let is_picture = part.name.starts_with("xl/media/");
            let same = match is_picture && part.links.is_empty() {
                true => self.same_picture(part)?,
                false => None,
            };
            if let Some(name) = same {
                names.push(name);
                continue;
            }
            let (stem, extension) = part.name.rsplit_once('.').unwrap_or((&part.name, "bin"));
            let stem = stem.trim_end_matches(|c: char| c.is_ascii_digit());
            let name = self.file.package.free_name(stem, extension);
            self.file
                .package
                .add_part(&name, &part.content_type, part.data.clone())?;
            names.push(name);
        }
        Ok(names)
    }

    fn same_picture(&mut self, part: &Part) -> Result<Option<String>, String> {
        let extension = part.name.rsplit('.').next().unwrap_or_default();
        let names = self.file.package.part_names().into_iter();
        let names = names.filter(|n| n.starts_with("xl/media/") && n.ends_with(extension));
        for name in names.take(MAX_COMPARED).collect::<Vec<_>>() {
            if self.file.package.bytes(&name)?.as_ref() == Some(&part.data) {
                return Ok(Some(name));
            }
        }
        Ok(None)
    }

    /// Makes the charts of a clip show the cells of the workbook they come from.
    fn lead_back(&mut self, clip: &mut DrawingClip, source: &Source) -> Result<(), String> {
        let is_new_kind = |p: &Part| p.content_type.contains("chartex");
        if clip.parts.iter().any(is_new_kind) {
            return Err("This newer kind of chart can only be copied within its workbook.".into());
        }
        let mut anchor =
            Document::parse(&clip.anchor).map_err(|_| "What was copied cannot be read.")?;
        leave_book(&mut anchor.root);
        clip.anchor = anchor.root.to_xml();
        let number = match clip.has_formulas() {
            true => self.workbook_link(source)?,
            false => return Ok(()),
        };
        for part in clip.parts.iter_mut().filter(|p| is_chart(&p.content_type)) {
            let text = String::from_utf8_lossy(&part.data).into_owned();
            let mut doc = Document::parse(&text).map_err(|_| "The copied chart cannot be read.")?;
            leave_book(&mut doc.root);
            lead_to(&mut doc.root, number, false);
            part.data = doc.to_xml().into_bytes();
        }
        Ok(())
    }

    /// The number that formulas have for another workbook, which is added when it is new.
    fn workbook_link(&mut self, source: &Source) -> Result<usize, String> {
        const TYPE: &str =
            "application/vnd.openxmlformats-officedocument.spreadsheetml.externalLink+xml";
        const MAIN: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
        let is_address =
            source.address.len() <= 2_000 && !source.address.contains(char::is_control);
        if !is_address || source.sheets.len() > 1_000 {
            return Err("What was copied cannot be read.".into());
        }
        let owner = self.file.workbook_part.clone();
        let links = self.file.package.relationships(&owner)?;
        let list = self.file.workbook.root.child("externalReferences");
        let known: Vec<Option<String>> = list
            .into_iter()
            .flat_map(|l| l.all("externalReference"))
            .map(|e| e.rel_id("id"))
            .collect();
        for (index, id) in known.iter().enumerate() {
            let Some(link) = links.iter().find(|l| Some(&l.id) == id.as_ref()) else {
                continue;
            };
            let books = self.file.package.relationships(&link.target)?;
            if books
                .iter()
                .any(|b| b.external && b.target == source.address)
            {
                self.name_sheets(&link.target, &source.sheets)?;
                return Ok(index + 1);
            }
        }
        let part = self
            .file
            .package
            .free_name("xl/externalLinks/externalLink", "xml");
        let book = Element::new("externalBook")
            .with("r:id", "rId1")
            .with_child(Element::new("sheetNames"));
        let root = Element::new("externalLink")
            .with("xmlns", MAIN)
            .with("xmlns:r", RELATIONSHIPS)
            .with_child(book);
        let package = &mut self.file.package;
        package.add_part(&part, TYPE, Document::new(root).to_xml())?;
        package.add_external_link(&part, "externalLinkPath", &source.address)?;
        let id = package.add_relationship(&owner, "externalLink", &part)?;
        let root = &mut self.file.workbook.root;
        let attr = super::objects::relationship_attribute(root);
        let list = root.ensure_ordered("externalReferences", super::sheets::WORKBOOK_ORDER);
        let entry = element(list.prefix(), "externalReference").with(&attr, id);
        list.push(entry);
        self.workbook_changed = true;
        self.name_sheets(&part, &source.sheets)?;
        Ok(known.len() + 1)
    }

    /// Lists the sheets of another workbook that formulas can name.
    fn name_sheets(&mut self, part: &str, sheets: &[String]) -> Result<(), String> {
        let mut doc = self.document(part)?;
        let Some(book) = doc.root.child_mut("externalBook") else {
            return Ok(());
        };
        let list = book.ensure_ordered(
            "sheetNames",
            &["sheetNames", "definedNames", "sheetDataSet"],
        );
        let known: Vec<String> = list
            .all("sheetName")
            .filter_map(|s| s.attr("val"))
            .collect();
        let prefix = list.prefix().to_owned();
        for name in sheets.iter().filter(|s| !known.contains(s)) {
            list.push(element(&prefix, "sheetName").with("val", name));
        }
        self.file.package.set(part, doc.to_xml());
        Ok(())
    }
}

/// How a workbook names another one: by its file name when both are in one folder, and else by the
/// whole path.
pub fn link_address(source: &Path, target: &Path) -> String {
    let encoded = |text: &str| {
        let mut out = String::new();
        for byte in text.bytes() {
            if byte.is_ascii_alphanumeric() || b"-._~/:\\()".contains(&byte) {
                out.push(char::from(byte));
            } else {
                out.push_str(&format!("%{byte:02X}"));
            }
        }
        out
    };
    let name = source.file_name().unwrap_or_default().to_string_lossy();
    if source.parent() == target.parent() {
        return encoded(&name);
    }
    let path = source.to_string_lossy();
    format!("file:///{}", encoded(path.trim_start_matches('/')))
}

/// The name of the file that an address leads to.
pub fn file_name(address: &str) -> String {
    let name = address.rsplit(['/', '\\']).next().unwrap_or(address);
    let mut bytes = Vec::new();
    let mut rest = name.as_bytes();
    while let Some((first, after)) = rest.split_first() {
        let code = after.get(..2).filter(|_| *first == b'%');
        let code = code.and_then(|c| u8::from_str_radix(std::str::from_utf8(c).ok()?, 16).ok());
        bytes.push(code.unwrap_or(*first));
        rest = if code.is_some() { &after[2..] } else { after };
    }
    String::from_utf8_lossy(&bytes).into_owned()
}
