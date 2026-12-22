//! The parts of an .xlsb that are the same in an .xlsx, such as drawings, charts, and pictures.

use std::collections::HashSet;

use crate::sheets::older::book::{Book, Links, Sheet};
use crate::sheets::package::{NewLink, Package, Relationship};
use crate::sheets::xml::{Element, Node};

/// What copied parts may lead to. Anything else is binary or needs more than the part itself.
const KINDS: [&str; 25] = [
    "activeXControlBinary",
    "audio",
    "chart",
    "chartColorStyle",
    "chartEx",
    "chartStyle",
    "chartUserShapes",
    "control",
    "ctrlProp",
    "customXml",
    "customXmlProps",
    "diagramColors",
    "diagramData",
    "diagramDrawing",
    "diagramLayout",
    "diagramQuickStyle",
    "drawing",
    "hdphoto",
    "image",
    "media",
    "oleObject",
    "package",
    "themeOverride",
    "threadedComment",
    "vmlDrawing",
];
const SLICERS: [&str; 2] = [
    "http://schemas.microsoft.com/office/drawing/2010/slicer",
    "http://schemas.microsoft.com/office/drawing/2012/timeslicer",
];

pub struct Copier<'a> {
    pub package: Package<'a>,
    done: HashSet<String>,
}

impl<'a> Copier<'a> {
    pub fn new(package: Package<'a>) -> Self {
        Self {
            package,
            done: HashSet::new(),
        }
    }

    /// Connects a new sheet to the part that the old one knows by this id, and copies the part.
    /// False when there is no such part.
    pub fn connect(
        &mut self,
        sheet: &mut Sheet,
        connections: &[Relationship],
        id: &str,
        book: &mut Book,
    ) -> Result<bool, String> {
        let Some(link) = connections.iter().find(|c| c.id == id) else {
            return Ok(false);
        };
        if !link.external && !self.copy(&link.target, book)? {
            return Ok(false);
        }
        sheet.links.keep(new_link(link));
        Ok(true)
    }

    /// Copies a part with everything that it leads to. False when it is missing.
    pub fn copy(&mut self, part: &str, book: &mut Book) -> Result<bool, String> {
        if !self.package.contains(part) {
            return Ok(false);
        }
        let mut waiting = vec![part.to_owned()];
        while let Some(part) = waiting.pop() {
            if !self.done.insert(part.clone()) {
                continue;
            }
            let Some(content) = self.content(&part, book)? else {
                continue;
            };
            let kind = self.package.content_type(&part)?;
            let kind = kind.unwrap_or_else(|| "application/octet-stream".into());
            book.add_part(&part, &kind, content);
            let mut links = Links::default();
            for link in self.package.relationships(&part)? {
                if !link.external {
                    let is_known = KINDS.contains(&link.kind.as_str());
                    if !is_known || !self.package.contains(&link.target) {
                        continue;
                    }
                    waiting.push(link.target.clone());
                }
                links.keep(new_link(&link));
            }
            book.connect(&part, &links);
        }
        Ok(true)
    }

    /// The content of a part without what the new workbook cannot have.
    fn content(&mut self, part: &str, book: &mut Book) -> Result<Option<Vec<u8>>, String> {
        let kind = self.package.content_type(part)?.unwrap_or_default();
        let is_drawing = kind.ends_with(".drawing+xml");
        if !is_drawing && !kind.ends_with(".chart+xml") {
            return self.package.bytes(part);
        }
        let Some(mut doc) = self.package.document(part)? else {
            return Ok(None);
        };
        if is_drawing {
            if !leave_out(&mut doc.root, shows_slicer) {
                return self.package.bytes(part);
            }
            book.note("Slicers and timelines are left out.");
        } else if !leave_pivot(&mut doc.root) {
            return self.package.bytes(part);
        }
        Ok(Some(doc.to_xml().into_bytes()))
    }
}

pub fn new_link(link: &Relationship) -> NewLink {
    NewLink {
        id: link.id.clone(),
        kind: link.full_kind.clone(),
        target: link.target.clone(),
        external: link.external,
    }
}

fn shows_slicer(e: &Element) -> bool {
    let is_one = e.local() == "graphicData"
        && e.attr("uri")
            .is_some_and(|uri| SLICERS.contains(&uri.as_str()));
    is_one || e.elements().any(shows_slicer)
}

/// Makes the chart of a pivot table an ordinary one that shows the cells it has.
fn leave_pivot(root: &mut Element) -> bool {
    let mut is_changed = leave_out(root, |e| e.local() == "pivotSource");
    for chart in root.elements_mut().filter(|e| e.local() == "chart") {
        is_changed |= leave_out(chart, |e| e.local() == "pivotFmts");
    }
    is_changed
}

/// Takes elements out of another one, and says whether there were any.
fn leave_out(from: &mut Element, is_one: impl Fn(&Element) -> bool) -> bool {
    let count = from.children.len();
    from.children
        .retain(|node| !matches!(node, Node::Element(e) if is_one(e)));
    from.children.len() != count
}
