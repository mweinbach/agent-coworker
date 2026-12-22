//! Notes on cells: their text, their author, and the box that shows them.

use super::notes::{BOXES, Kind, TALKS, TEXT_PARTS, TEXTS};
use super::ops::Action;
use super::{Editor, element};
use crate::sheets::layout::Metrics;
use crate::sheets::model::{Area, MAX_ROWS};
use crate::sheets::notes::{cell_of, style_of};
use crate::sheets::sheet_xml::text_element;
use crate::sheets::xml::{Document, Element};

const MAX_TEXT: usize = 32_767;
const MAX_AUTHOR: usize = 255;
/// Points, as Excel makes a new box.
const USUAL: (f64, f64) = (108.0, 59.25);
const SIZES: std::ops::RangeInclusive<f64> = 5.0..=2_000.0;
const PIXELS: f64 = 4.0 / 3.0;
const BOX_ROOT: &str = r##"<xml xmlns:v="urn:schemas-microsoft-com:vml" xmlns:o="urn:schemas-microsoft-com:office:office" xmlns:x="urn:schemas-microsoft-com:office:excel"><o:shapelayout v:ext="edit"><o:idmap v:ext="edit" data="1"/></o:shapelayout><v:shapetype id="_x0000_t202" coordsize="21600,21600" o:spt="202" path="m,l,21600r21600,l21600,xe"><v:stroke joinstyle="miter"/><v:path gradientshapeok="t" o:connecttype="rect"/></v:shapetype></xml>"##;
const BOX: &str = r##"<v:shape xmlns:v="urn:schemas-microsoft-com:vml" xmlns:o="urn:schemas-microsoft-com:office:office" xmlns:x="urn:schemas-microsoft-com:office:excel" type="#_x0000_t202" style="position:absolute;z-index:1;visibility:hidden" fillcolor="#ffffe1" o:insetmode="auto"><v:fill color2="#ffffe1"/><v:shadow on="t" color="black" obscured="t"/><v:path o:connecttype="none"/><v:textbox style="mso-direction-alt:auto"><div style="text-align:left"/></v:textbox><x:ClientData ObjectType="Note"><x:MoveWithCells/><x:SizeWithCells/><x:Anchor/><x:AutoFill>False</x:AutoFill><x:Row/><x:Column/></x:ClientData></v:shape>"##;
const LETTERS: &str =
    r#"<rPr><sz val="9"/><color indexed="81"/><rFont val="Tahoma"/><family val="2"/></rPr>"#;

/// What an operation says about a note. What is missing stays.
struct Change<'a> {
    text: Option<&'a str>,
    author: Option<&'a str>,
    visible: Option<bool>,
    size: (Option<f64>, Option<f64>),
}

/// Changes one setting in the style of a box.
fn set_style(shape: &mut Element, name: &str, value: &str) {
    let style = shape.attr("style").unwrap_or_default();
    let mut parts: Vec<&str> = style
        .split(';')
        .filter(|part| {
            let key = part.split(':').next().unwrap_or_default().trim();
            !key.is_empty() && key != name
        })
        .collect();
    let new = format!("{name}:{value}");
    parts.push(&new);
    let style = parts.join(";");
    shape.set_attr("style", &style);
}

fn is_at(e: &Element, area: Area) -> bool {
    let own = e.attr("ref").and_then(|r| Area::parse(&r));
    own.is_some_and(|own| area.covers(own))
}

/// Gives a note another text in the letters that it had.
fn write_text(note: &mut Element, text: &str) -> Result<(), String> {
    let prefix = note.prefix().to_owned();
    let old = note.child("text").and_then(|body| {
        let mut runs = body.elements().filter(|e| e.local() == "r");
        runs.next()?.child("rPr").cloned()
    });
    let letters = match old {
        Some(letters) => letters,
        None => {
            let mut letters = Document::parse(LETTERS)?.root;
            letters.walk_mut(&mut |e| e.name = format!("{prefix}{}", e.local()));
            letters
        }
    };
    let run = element(&prefix, "r")
        .with_child(letters)
        .with_child(text_element(format!("{prefix}t"), text));
    note.remove_all("text");
    note.insert_ordered(
        element(&prefix, "text").with_child(run),
        &["text", "commentPr"],
    );
    Ok(())
}

impl Editor<'_> {
    pub fn change_note(&mut self, action: &Action) -> Result<String, String> {
        let Action::Note {
            range,
            sheet,
            text,
            author,
            visible,
            width,
            height,
        } = action
        else {
            return Err("This is not a note.".into());
        };
        let (sheet, area) = self.place(range, sheet)?;
        let place = self.name_of(sheet, area);
        if text == &Some(None) {
            self.remove_notes(sheet, area)?;
            return Ok(format!("Removed the notes of {place}."));
        }
        let cell = Area::cell(area.top, area.left);
        let is_merged = area.cells() > 1 && self.merges(sheet)?.contains(&area);
        if area.cells() > 1 && !is_merged {
            return Err("A note belongs to one cell. Give one cell as \"range\".".into());
        }
        let change = Change {
            text: text.as_ref().and_then(|t| t.as_deref()),
            author: author.as_deref(),
            visible: *visible,
            size: (*width, *height),
        };
        let mut sizes = [change.size.0, change.size.1].into_iter().flatten();
        if !sizes.all(|v| SIZES.contains(&v)) {
            return Err("\"width\" and \"height\" are points between 5 and 2000.".into());
        }
        if change.text.is_some_and(|t| t.chars().count() > MAX_TEXT) {
            return Err(format!("A note has at most {MAX_TEXT} characters."));
        }
        if self.has_talk(sheet, cell)? {
            return Err(format!(
                "{place} has a comment with replies, which cannot be changed here. Remove it with \"text\": null, or change it in Excel."
            ));
        }
        self.write_note(sheet, cell, &change)?;
        self.write_box(sheet, cell, &change)?;
        Ok(format!("Changed the note of {place}."))
    }

    fn has_talk(&mut self, sheet: usize, cell: Area) -> Result<bool, String> {
        let Some(part) = self.notes_part(sheet, &TALKS)? else {
            return Ok(false);
        };
        Ok(self
            .document(&part)?
            .root
            .elements()
            .any(|e| is_at(e, cell)))
    }

    fn remove_notes(&mut self, sheet: usize, area: Area) -> Result<(), String> {
        let is_in = |e: &Element| cell_of(e).is_some_and(|(row, col)| area.contains(row, col));
        let mut edit =
            |kind: &Kind, change: &dyn Fn(&mut Element)| match self.notes_part(sheet, kind)? {
                Some(part) => self.shift_document(&part, |root| change(root)),
                None => Ok(()),
            };
        edit(&TEXTS, &|root| {
            if let Some(list) = root.child_mut("commentList") {
                list.retain_elements(|e| !is_at(e, area));
            }
        })?;
        edit(&TALKS, &|root| root.retain_elements(|e| !is_at(e, area)))?;
        edit(&BOXES, &|root| root.retain_elements(|e| !is_in(e)))
    }

    fn write_note(&mut self, sheet: usize, cell: Area, change: &Change<'_>) -> Result<(), String> {
        let place = self.name_of(sheet, cell);
        let missing = || format!("There is no note on {place}. Give its \"text\".");
        let part = match self.notes_part(sheet, &TEXTS)? {
            Some(part) => part,
            None if change.text.is_none() => return Err(missing()),
            None => {
                let root = Element::new("comments")
                    .with(
                        "xmlns",
                        "http://schemas.openxmlformats.org/spreadsheetml/2006/main",
                    )
                    .with_child(Element::new("authors"))
                    .with_child(Element::new("commentList"));
                self.add_notes_part(sheet, &TEXTS, root)?
            }
        };
        let mut doc = self.document(&part)?;
        let prefix = doc.root.prefix().to_owned();
        let list = doc.root.ensure_ordered("commentList", TEXT_PARTS);
        let is_new = !list.elements().any(|e| is_at(e, cell));
        if is_new {
            if change.text.is_none() {
                return Err(missing());
            }
            // Excel expects them in the order of the rows.
            let key = |e: &Element| {
                let area = e.attr("ref").and_then(|r| Area::parse(&r));
                area.map(|a| (a.top, a.left))
            };
            let own = (cell.top, cell.left);
            let before = list.elements().filter(|e| key(e) < Some(own)).count();
            let note = element(&prefix, "comment").with("ref", cell);
            let mut notes: Vec<Element> = list.elements().cloned().collect();
            notes.insert(before, note);
            list.children.clear();
            notes.into_iter().for_each(|n| list.push(n));
        }
        if is_new || change.author.is_some() {
            let author = change.author.unwrap_or_default();
            let author: String = author.chars().take(MAX_AUTHOR).collect();
            let authors = doc.root.ensure_ordered("authors", TEXT_PARTS);
            let known = authors.all("author").position(|a| a.text() == author);
            let index = known.unwrap_or_else(|| {
                authors.push(element(&prefix, "author").with_text(&author));
                authors.all("author").count() - 1
            });
            let list = doc.root.child_mut("commentList").into_iter();
            for note in list.flat_map(Element::elements_mut) {
                if is_at(note, cell) {
                    note.set_attr("authorId", &index.to_string());
                }
            }
        }
        if let Some(text) = change.text {
            let list = doc.root.child_mut("commentList").into_iter();
            for note in list.flat_map(Element::elements_mut) {
                if is_at(note, cell) {
                    write_text(note, text)?;
                }
            }
        }
        self.file.package.set(&part, doc.to_xml());
        Ok(())
    }

    fn write_box(&mut self, sheet: usize, cell: Area, change: &Change<'_>) -> Result<(), String> {
        let part = match self.notes_part(sheet, &BOXES)? {
            Some(part) => part,
            None => {
                let mut root = Document::parse(BOX_ROOT)?.root;
                let block = self.free_block()?.to_string();
                let layout = root.child_mut("shapelayout");
                if let Some(map) = layout.and_then(|l| l.child_mut("idmap")) {
                    map.set_attr("data", &block);
                }
                self.add_notes_part(sheet, &BOXES, root)?
            }
        };
        let mut doc = self.document(&part)?;
        let is_own = |e: &Element| cell_of(e) == Some((cell.top, cell.left));
        let is_new = !doc.root.elements().any(is_own);
        if is_new {
            let mut shape = Document::parse(BOX)?.root;
            let id = super::notes::free_shape(&doc.root);
            shape.set_attr("id", &format!("_x0000_s{id}"));
            if let Some(data) = shape.child_mut("ClientData") {
                for (name, value) in [("Row", cell.top), ("Column", cell.left)] {
                    if let Some(e) = data.child_mut(name) {
                        e.set_text(&value.to_string());
                    }
                }
            }
            doc.root.push(shape);
        }
        let Some(shape) = doc.root.elements_mut().find(|e| is_own(e)) else {
            return Ok(());
        };
        if let Some(is_shown) = change.visible {
            set_style(
                shape,
                "visibility",
                if is_shown { "visible" } else { "hidden" },
            );
            let prefix = shape.child("ClientData").map(|d| d.prefix().to_owned());
            if let (Some(prefix), Some(data)) = (prefix, shape.child_mut("ClientData")) {
                data.remove_all("Visible");
                if is_shown {
                    data.push(element(&prefix, "Visible"));
                }
            }
        }
        if is_new || change.size != (None, None) {
            let old = |name: &str| {
                let value = style_of(shape, name)?;
                value.strip_suffix("pt")?.trim().parse::<f64>().ok()
            };
            let size = (
                change.size.0.or(old("width")).unwrap_or(USUAL.0),
                change.size.1.or(old("height")).unwrap_or(USUAL.1),
            );
            set_style(shape, "width", &format!("{}pt", size.0));
            set_style(shape, "height", &format!("{}pt", size.1));
            let anchor = shape
                .child_mut("ClientData")
                .and_then(|data| data.child_mut("Anchor"));
            if let Some(anchor) = anchor {
                let numbers = self.box_anchor(sheet, cell, size)?;
                anchor.set_text(&numbers.map(|n| n.to_string()).join(", "));
            }
        }
        self.file.package.set(&part, doc.to_xml());
        Ok(())
    }

    /// The columns and rows that a box next to its cell covers, each with an offset in pixels.
    fn box_anchor(&self, sheet: usize, cell: Area, size: (f64, f64)) -> Result<[u32; 8], String> {
        // As many rows as the largest box can cover.
        let rows = cell.top.saturating_sub(1)..=(cell.top + 200).min(MAX_ROWS - 1);
        let (book, frame) = self.file.frame(sheet, rows)?;
        let metrics = Metrics::new(&book, &frame);
        let left = metrics.x(cell.left + 1) + 11.25;
        let top = (metrics.y(cell.top) - 7.5).max(1.5);
        let corner = |x: f64, y: f64| {
            let (col, row) = (metrics.col_at(x), metrics.row_at(y));
            let pixels = |points: f64| (points.max(0.0) * PIXELS).round() as u32;
            [
                col,
                pixels(x - metrics.x(col)),
                row,
                pixels(y - metrics.y(row)),
            ]
        };
        let ([a, b, c, d], [e, f, g, h]) = (corner(left, top), corner(left + size.0, top + size.1));
        Ok([a, b, c, d, e, f, g, h])
    }
}
