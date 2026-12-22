//! Notes on cells: a part with their texts, and one with the boxes that show them.

use std::fmt::Write as _;

use super::book::{Book, Links, Sheet};
use super::texts::rich_text;
use crate::sheets::model::cell_name;
use crate::sheets::xml::{Document, Element, escape};

/// Where a box is: the column and the pixels from its left edge, the row and the pixels from its
/// top, and the same for the lower right corner.
pub type BoxPlace = [u32; 8];

#[derive(Default)]
pub struct Note {
    pub row: u32,
    pub col: u32,
    pub author: String,
    /// The text in parts, each with the properties of its font.
    pub text: Vec<(String, Option<Element>)>,
    pub is_shown: bool,
    pub place: Option<BoxPlace>,
    pub fill: Option<[u8; 3]>,
}

const MAX_NOTES: usize = 65_000;

const HEAD: &str = r##"<xml xmlns:v="urn:schemas-microsoft-com:vml" xmlns:o="urn:schemas-microsoft-com:office:office" xmlns:x="urn:schemas-microsoft-com:office:excel">
<v:shapetype id="_x0000_t202" coordsize="21600,21600" o:spt="202" path="m,l,21600r21600,l21600,xe"><v:stroke joinstyle="miter"/><v:path gradientshapeok="t" o:connecttype="rect"/></v:shapetype>"##;

impl Note {
    fn usual_place(&self) -> BoxPlace {
        let row = self.row.saturating_sub(1);
        [self.col + 1, 15, row, 10, self.col + 3, 15, row + 5, 4]
    }

    fn shape(&self, number: usize, out: &mut String) {
        let place = self.place.unwrap_or_else(|| self.usual_place());
        let [r, g, b] = self.fill.unwrap_or([0xff, 0xff, 0xe1]);
        let hidden = if self.is_shown {
            ""
        } else {
            ";visibility:hidden"
        };
        let shown = if self.is_shown { "<x:Visible/>" } else { "" };
        let numbers = place.map(|n| n.to_string()).join(", ");
        let _ = write!(
            out,
            r##"<v:shape id="_x0000_s{number}" type="#_x0000_t202" style="position:absolute;margin-left:60pt;margin-top:1.5pt;width:108pt;height:60pt;z-index:{number}{hidden}" fillcolor="#{r:02x}{g:02x}{b:02x}" o:insetmode="auto"><v:fill color2="#{r:02x}{g:02x}{b:02x}"/><v:shadow on="t" color="black" obscured="t"/><v:path o:connecttype="none"/><v:textbox style="mso-direction-alt:auto"><div style="text-align:left"></div></v:textbox><x:ClientData ObjectType="Note"><x:MoveWithCells/><x:SizeWithCells/><x:Anchor>{numbers}</x:Anchor><x:AutoFill>False</x:AutoFill><x:Row>{}</x:Row><x:Column>{}</x:Column>{shown}</x:ClientData></v:shape>"##,
            self.row, self.col
        );
    }
}

impl Book {
    /// Adds the notes of a sheet, with new boxes for them unless the sheet has some already.
    pub fn add_notes(&mut self, sheet: &mut Sheet, mut notes: Vec<Note>, needs_boxes: bool) {
        notes.sort_by_key(|n| (n.row, n.col));
        notes.dedup_by_key(|n| (n.row, n.col));
        if notes.is_empty() {
            return;
        }
        if notes.len() > MAX_NOTES {
            notes.truncate(MAX_NOTES);
            self.note(format!(
                "Only the first {MAX_NOTES} notes of a sheet are kept."
            ));
        }
        let mut authors: Vec<&str> = notes.iter().map(|n| n.author.as_str()).collect();
        authors.sort_unstable();
        authors.dedup();
        let mut list = Element::new("commentList");
        for note in &notes {
            let author = authors.binary_search(&note.author.as_str()).unwrap_or(0);
            list.push(
                Element::new("comment")
                    .with("ref", cell_name(note.row, note.col))
                    .with("authorId", author)
                    .with_child(rich_text("text", &note.text)),
            );
        }
        let mut names = Element::new("authors");
        for author in &authors {
            names.push(Element::new("author").with_text(author));
        }
        let root = Element::new("comments")
            .with("xmlns", super::book::MAIN)
            .with_child(names)
            .with_child(list);
        let part = self.part_name("xl/comments", "xml");
        self.add_part(
            &part,
            "application/vnd.openxmlformats-officedocument.spreadsheetml.comments+xml",
            Document::new(root).to_xml(),
        );
        sheet.links.add("comments", &part);
        if needs_boxes {
            self.add_note_boxes(sheet, &notes);
        }
    }

    fn add_note_boxes(&mut self, sheet: &mut Sheet, notes: &[Note]) {
        // The boxes of each sheet have numbers of their own, 1024 to a block.
        let block = self.note_blocks + 1;
        self.note_blocks += notes.len() / 1_024 + 1;
        let blocks: Vec<String> = (block..=self.note_blocks).map(|b| b.to_string()).collect();
        let mut boxes = String::from(HEAD);
        let _ = write!(
            boxes,
            r#"<o:shapelayout v:ext="edit"><o:idmap v:ext="edit" data="{}"/></o:shapelayout>"#,
            escape(&blocks.join(","))
        );
        for (i, note) in notes.iter().enumerate() {
            note.shape(block * 1_024 + i + 1, &mut boxes);
        }
        boxes.push_str("</xml>");
        let part = self.part_name("xl/drawings/vmlDrawing", "vml");
        self.add_part(
            &part,
            "application/vnd.openxmlformats-officedocument.vmlDrawing",
            boxes,
        );
        let id = sheet.links.add("vmlDrawing", &part);
        sheet.add(Element::new("legacyDrawing").with("r:id", id));
    }

    /// Adds a drawing that was put together as text.
    pub fn add_shapes(
        &mut self,
        sheet: &mut Sheet,
        shapes: &str,
        links: &Links,
    ) -> Result<(), String> {
        const HEAD: &str = r#"<xdr:wsDr xmlns:xdr="http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">"#;
        let drawing = Document::parse(&format!("{HEAD}{shapes}</xdr:wsDr>"))?;
        self.add_drawing(sheet, drawing.root, links);
        Ok(())
    }
}
