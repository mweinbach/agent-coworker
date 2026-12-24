//! Fixtures for `blood/doc_files`, see [`super`].

use std::fmt::Write as _;
use std::sync::Arc;

use serde_json::{Value, json};

use super::expect_json;
use crate::render::Color;

// The modules are private in `docs`, so this loads those that the package is a port of once more.
#[path = "../docs"]
#[allow(dead_code, unused_imports, clippy::duplicate_mod)]
mod docs {
    #[path = "content.rs"]
    pub mod content;
    #[path = "document.rs"]
    pub mod document;
    #[path = "look.rs"]
    pub mod look;
    #[path = "macros.rs"]
    pub mod macros;
    #[path = "numbering.rs"]
    pub mod numbering;
    #[path = "package.rs"]
    pub mod package;
    #[path = "props.rs"]
    pub mod props;
    #[path = "shared.rs"]
    mod shared;
    #[path = "styles.rs"]
    pub mod styles;
    #[path = "theme.rs"]
    pub mod theme;
    #[path = "wml/mod.rs"]
    pub mod wml;
    #[path = "xml.rs"]
    pub mod xml;

    /// What `document.rs` needs of the editor.
    mod edit {
        use super::xml::{NodeId, Xml};

        pub fn change_kind(xml: &Xml, node: NodeId) -> Option<&'static str> {
            match xml.tag(node) {
                "ins" | "moveTo" | "del" | "moveFrom" | "rPrChange" | "pPrChange"
                | "tblPrChange" | "trPrChange" | "tcPrChange" | "sectPrChange"
                | "tblGridChange" | "tblPrExChange" | "cellIns" | "cellDel" => Some("change"),
                _ => None,
            }
        }
    }

    /// What `wml` needs of the readers of other files.
    mod convert {
        pub const TOO_LONG: &str = "The document is too long to show with its formatting.";
        pub const MAX_BODY: usize = 8 * 1024 * 1024;
    }
}

use docs::content::{
    Anchor, Block, Cell, Change, Object, Para, Piece, PieceKind, Position, Relative, Row, Shape,
    ShapeKind, Table, TableWidth, Wrap,
};
use docs::document::{Docx, Notes, Section};
use docs::numbering::format_number;
use docs::props::{Border, ParaProps, RunProps};
use docs::styles::{Borders, Formats, TableFormat};
use docs::wml::{
    self, Chars, Content, Drawing, Edges, Finished, FloatingTable, Fonts, Frame, List, ListLevel,
    ListUse, Media, Paint, Shade, Stamp, Story, StyleKind, highlight_name, number_format,
    shade_name,
};

const AREA: &str = "doc_files";

/// Writes what was read as lines of text. The Blood package writes the same, so a difference shows in its line.
#[derive(Default)]
struct Dump {
    out: String,
    depth: usize,
}

/// Thousandths, as Rust has `f32` and Blood has `f64`.
fn num(value: f32) -> i64 {
    (f64::from(value) * 1000.0).round() as i64
}

fn quoted(text: &str) -> String {
    serde_json::to_string(text).expect("JSON")
}

fn hex(c: Color) -> String {
    format!("{:02x}{:02x}{:02x}{:02x}", c.r, c.g, c.b, c.a)
}

fn ink(c: Option<Color>) -> String {
    c.map_or_else(|| "none".into(), hex)
}

fn edge(b: Border) -> String {
    let (width, space) = (num(b.width), num(b.space));
    format!("{width}/{}/{:?}/{space}", hex(b.color), b.style)
}

impl Dump {
    fn line(&mut self, kind: &str) {
        if !self.out.is_empty() {
            self.out.push('\n');
        }
        self.out.push_str(&"  ".repeat(self.depth));
        self.out.push_str(kind);
    }

    fn put(&mut self, name: &str, value: impl std::fmt::Display) {
        let _ = write!(self.out, " {name}={value}");
    }

    fn some<T>(&mut self, name: &str, value: Option<T>, show: impl Fn(T) -> String) {
        if let Some(value) = value {
            self.put(name, show(value));
        }
    }

    fn on(&mut self, name: &str, value: bool) {
        if value {
            self.put(name, 1);
        }
    }

    fn sides(&mut self, name: &str, sides: [f32; 4]) {
        let [a, b, c, d] = sides.map(num);
        self.put(name, format!("{a},{b},{c},{d}"));
    }

    fn borders(&mut self, b: &Borders) {
        for (name, side) in [
            ("bt", b.top),
            ("bl", b.left),
            ("bb", b.bottom),
            ("br", b.right),
            ("bh", b.inside_h),
            ("bv", b.inside_v),
        ] {
            self.some(name, side, edge);
        }
    }

    fn run(&mut self, r: &RunProps) {
        let text = |t: &String| quoted(t);
        let flag = |b: bool| u8::from(b).to_string();
        let size = |v: f32| num(v).to_string();
        self.some("style", r.style.as_ref(), text);
        self.some("font", r.font.as_ref(), text);
        self.some("ea", r.font_east_asia.as_ref(), text);
        self.some("cs", r.font_complex.as_ref(), text);
        self.some("sz", r.size, size);
        self.some("szcs", r.size_complex, size);
        self.some("b", r.bold, flag);
        self.some("i", r.italic, flag);
        self.some("caps", r.caps, flag);
        self.some("small", r.small_caps, flag);
        self.some("strike", r.strike, flag);
        self.some("hidden", r.hidden, flag);
        self.some("u", r.underline, flag);
        self.some("color", r.color, ink);
        self.some("hl", r.highlight, ink);
        self.some("fill", r.fill, ink);
        self.some("va", r.vert_align, |v| format!("{v:?}"));
        self.some("pos", r.position, size);
        self.some("sp", r.spacing, size);
        self.some("kern", r.kern, flag);
        self.some("rtl", r.rtl, flag);
    }

    fn para_props(&mut self, p: &ParaProps) {
        let flag = |b: bool| u8::from(b).to_string();
        let size = |v: f32| num(v).to_string();
        self.some("style", p.style.as_ref(), |t| quoted(t));
        self.some("jc", p.justify, |j| j.name().to_owned());
        self.some("left", p.left, size);
        self.some("right", p.right, size);
        self.some("first", p.first, size);
        self.some("before", p.before, size);
        self.some("after", p.after, size);
        self.some("beforeauto", p.before_auto, flag);
        self.some("afterauto", p.after_auto, flag);
        self.some("line", p.line, |l| format!("{}/{:?}", num(l.0), l.1));
        self.some("keepnext", p.keep_next, flag);
        self.some("keeplines", p.keep_lines, flag);
        self.some("breakbefore", p.page_break_before, flag);
        self.some("widow", p.widow_control, flag);
        self.some("contextual", p.contextual, flag);
        self.some("bidi", p.bidi, flag);
        self.some("num", p.num_id, |v| v.to_string());
        self.some("level", p.num_level, |v| v.to_string());
        self.some("outline", p.outline, |v| v.to_string());
        for tab in &p.tabs {
            let align = tab.align.map_or("Clear".into(), |a| format!("{a:?}"));
            let leader = tab.leader.map_or(0, u32::from);
            self.put("tab", format!("{}/{align}/{leader}", num(tab.position)));
        }
        self.some("top", p.top, edge);
        self.some("bottom", p.bottom, edge);
        self.some("leftb", p.left_border, edge);
        self.some("rightb", p.right_border, edge);
        self.some("between", p.between, edge);
        self.some("fill", p.fill, ink);
    }

    fn change(&mut self, name: &str, c: Option<&Change>) {
        if let Some(c) = c {
            let kind = if c.insertion { "ins" } else { "del" };
            let (id, author, date) = (quoted(&c.id), quoted(&c.author), quoted(&c.date));
            self.put(name, format!("{kind}/{id}/{author}/{date}"));
        }
    }

    fn blocks(&mut self, blocks: &[Block]) {
        for block in blocks {
            match block {
                Block::Para(p) => self.para(p),
                Block::Table(t) => self.table(t),
            }
        }
    }

    fn para(&mut self, p: &Para) {
        self.line("para");
        self.put("id", &p.id);
        self.put("text", quoted(&p.text));
        self.para_props(&p.props);
        self.on("section", p.section.is_some());
        self.change("mark", p.mark_change.as_ref());
        for (id, from, to) in &p.comments {
            self.put("comment", format!("{}/{from}/{to}", quoted(id)));
        }
        for (name, at) in &p.bookmarks {
            self.put("bookmark", format!("{}/{at}", quoted(name)));
        }
        self.depth += 1;
        self.line("look");
        self.run(&p.mark);
        if let Some(l) = &p.label {
            self.line("label");
            self.put("text", quoted(&l.text));
            self.put("suffix", format!("{:?}", l.suffix));
            self.some("jc", l.justify, |j| j.name().to_owned());
            self.on("bullet", l.bullet);
            self.run(&l.run);
        }
        for piece in &p.pieces {
            self.piece(piece);
        }
        self.depth -= 1;
    }

    fn piece(&mut self, p: &Piece) {
        let (kind, detail) = match &p.kind {
            PieceKind::Text => ("text", None),
            PieceKind::Tab => ("tab", None),
            PieceKind::Break => ("break", None),
            PieceKind::Object(_) => ("object", None),
            PieceKind::Footnote(id) => ("footnote", Some(id)),
            PieceKind::Endnote(id) => ("endnote", Some(id)),
            PieceKind::NoteMark => ("notemark", None),
            PieceKind::Math(text) => ("math", Some(text)),
            PieceKind::Field => ("field", None),
            PieceKind::Deleted(text) => ("deleted", Some(text)),
        };
        self.line(kind);
        self.put("at", format!("{}/{}", p.start, p.end));
        self.some("detail", detail, |t| quoted(t));
        self.some("link", p.link.as_ref(), |t| quoted(t));
        self.some("field", p.field.as_ref(), |t| quoted(t));
        self.change("change", p.change.as_deref());
        self.run(&p.props);
        if let PieceKind::Object(object) = &p.kind {
            self.depth += 1;
            self.object(object);
            self.depth -= 1;
        }
    }

    fn table(&mut self, t: &Table) {
        self.line("table");
        self.put("id", &t.id);
        self.some("style", t.style.as_ref(), |s| quoted(s));
        for column in &t.grid {
            self.put("col", num(*column));
        }
        match t.width {
            TableWidth::Auto => {}
            TableWidth::Points(w) => self.put("points", num(w)),
            TableWidth::Share(w) => self.put("share", num(w)),
        }
        self.put("indent", num(t.indent));
        self.some("jc", t.justify, |j| j.name().to_owned());
        self.on("fixed", t.fixed);
        self.on("rtl", t.rtl);
        self.some("float", t.float.as_ref(), anchor);
        self.depth += 1;
        for row in &t.rows {
            self.row(row);
        }
        self.depth -= 1;
    }

    fn row(&mut self, r: &Row) {
        self.line("row");
        self.some("height", r.height, |(h, exact)| {
            format!("{}/{}", num(h), u8::from(exact))
        });
        self.on("header", r.header);
        self.on("cantsplit", r.cant_split);
        self.change("change", r.change.as_ref());
        self.depth += 1;
        for cell in &r.cells {
            self.cell(cell);
        }
        self.depth -= 1;
    }

    fn cell(&mut self, c: &Cell) {
        self.line("cell");
        self.put("at", format!("{}/{}/{}", c.column, c.span, c.rows));
        self.some("width", c.width, |w| num(w).to_string());
        self.sides("margins", c.margins);
        self.borders(&c.borders);
        self.some("fill", c.fill, hex);
        self.put("align", format!("{:?}", c.align));
        self.on("vertical", c.vertical_text);
        self.depth += 1;
        self.blocks(&c.blocks);
        self.depth -= 1;
    }

    fn object(&mut self, o: &Object) {
        self.line("drawing");
        self.put("size", format!("{}/{}", num(o.width), num(o.height)));
        self.put("name", quoted(&o.name));
        self.put("alt", quoted(&o.alt));
        self.some("anchor", o.anchor.as_ref(), anchor);
        self.depth += 1;
        for shape in &o.shapes {
            self.shape(shape);
        }
        self.depth -= 1;
    }

    fn shape(&mut self, s: &Shape) {
        self.line("shape");
        self.sides("area", [s.x, s.y, s.width, s.height]);
        self.put("rot", num(s.rotation));
        self.on("fliph", s.flip.0);
        self.on("flipv", s.flip.1);
        match &s.kind {
            ShapeKind::Picture { part, crop } => {
                self.put("picture", quoted(part.as_deref().unwrap_or_default()));
                self.sides("crop", *crop);
            }
            ShapeKind::Preset(name) => self.put("preset", quoted(name)),
            ShapeKind::Other(name) => self.put("other", quoted(name)),
        }
        self.some("fill", s.fill, hex);
        self.some("line", s.line, |(c, w)| format!("{}/{}", hex(c), num(w)));
        self.sides("insets", s.insets);
        self.put("align", format!("{:?}", s.text_align));
        self.depth += 1;
        self.blocks(&s.text);
        self.depth -= 1;
    }

    fn section(&mut self, s: &Section) {
        self.line("section");
        self.put("start", format!("{:?}", s.start));
        self.put("size", format!("{}/{}", num(s.width), num(s.height)));
        self.sides("margins", s.margins);
        self.put("header", num(s.header_distance));
        self.put("footer", num(s.footer_distance));
        for (width, space) in &s.columns {
            self.put("col", format!("{}/{}", num(*width), num(*space)));
        }
        self.on("line", s.column_line);
        self.on("title", s.title_page);
        self.some("first", s.first_number, |n| n.to_string());
        self.put("format", quoted(&s.number_format));
        self.on("centered", s.vertical_center);
        for (which, part) in &s.headers {
            self.put("head", format!("{}/{}", which.name(), quoted(part)));
        }
        for (which, part) in &s.footers {
            self.put("foot", format!("{}/{}", which.name(), quoted(part)));
        }
        let [top, left, bottom, right] = s.borders;
        self.borders(&Borders {
            top,
            left,
            bottom,
            right,
            ..Borders::default()
        });
        self.on("fromtext", s.borders_from_text);
    }

    fn notes(&mut self, kind: &str, notes: &Notes) {
        let mut ids: Vec<_> = notes.keys().collect();
        ids.sort();
        for id in ids {
            self.line(kind);
            self.put("id", quoted(id));
            self.depth += 1;
            self.blocks(&notes[id]);
            self.depth -= 1;
        }
    }

    fn table_format(&mut self, f: &TableFormat) {
        self.borders(&f.borders);
        for (name, side) in ["mt", "ml", "mb", "mr"].iter().zip(f.margins) {
            self.some(name, side, |v| num(v).to_string());
        }
        self.some("fill", f.fill, ink);
        self.some("indent", f.indent, |v| num(v).to_string());
    }

    fn formats(&mut self, f: &Formats) {
        const COLORS: [&str; 16] = [
            "dk1",
            "lt1",
            "dk2",
            "lt2",
            "accent1",
            "accent2",
            "accent3",
            "accent4",
            "accent5",
            "accent6",
            "hlink",
            "folHlink",
            "text1",
            "background2",
            "hyperlink",
            "nothing",
        ];
        self.line("theme");
        for name in COLORS {
            self.some(name, f.theme.named(name), hex);
        }
        for name in ["minorHAnsi", "majorHAnsi", "minorEastAsia", "majorBidi"] {
            self.some(name, f.theme.font(name), |t| quoted(&t));
        }
        self.line("settings");
        let s = &f.settings;
        self.on("evenodd", s.even_and_odd);
        self.put("tab", num(s.default_tab));
        self.on("addspacing", s.add_spacing);
        self.on("track", s.track_changes);
        self.on("guttertop", s.gutter_top);
        self.on("atmargin", s.table_border_at_margin);
        for style in &f.styles.list {
            self.style(f, &style.id);
        }
    }

    fn style(&mut self, f: &Formats, id: &str) {
        const PARTS: [&str; 13] = [
            "wholeTable",
            "firstRow",
            "lastRow",
            "firstCol",
            "lastCol",
            "band1Horz",
            "band2Horz",
            "band1Vert",
            "band2Vert",
            "nwCell",
            "neCell",
            "swCell",
            "seCell",
        ];
        let Some(style) = f.styles.get(id) else {
            return;
        };
        self.line("style");
        self.put("id", quoted(id));
        self.put("name", quoted(&style.name));
        self.put("kind", format!("{:?}", style.kind));
        self.some("next", style.next.as_ref(), |t| quoted(t));
        self.some("heading", f.styles.heading_level(id), |v| v.to_string());
        for style in f.styles.chain(id) {
            self.put("on", quoted(&style.id));
        }
        self.depth += 1;
        let direct = ParaProps {
            style: Some(id.to_owned()),
            ..ParaProps::default()
        };
        let resolved = f.paragraph(direct, None);
        self.line("para");
        self.para_props(&resolved.para);
        self.line("look");
        self.run(&resolved.run);
        self.line("all");
        self.table_format(&f.styles.table_format(id));
        for part in PARTS {
            if let Some(found) = f.styles.table_part(id, part) {
                self.line(part);
                self.para_props(&found.para);
                self.run(&found.run);
                self.borders(&found.borders);
                self.some("fill", found.fill, ink);
            }
        }
        self.depth -= 1;
    }
}

fn anchor(a: &Anchor) -> String {
    let place = |(from, at): (Relative, Position)| {
        let at = match at {
            Position::Offset(by) => num(by).to_string(),
            at => format!("{at:?}"),
        };
        format!("{from:?}:{at}")
    };
    let [top, left, bottom, right] = a.distance.map(num);
    let wrap: Wrap = a.wrap;
    let (across, down, behind) = (place(a.horizontal), place(a.vertical), u8::from(a.behind));
    format!("{across}/{down}/{wrap:?}/{behind}/{top},{left},{bottom},{right}")
}

/// All of a document, or why it can't be opened.
fn dump(bytes: &[u8]) -> String {
    let docx = match Docx::open(bytes) {
        Ok(docx) => docx,
        Err(error) => return format!("error: {error}"),
    };
    let mut out = Dump::default();
    out.formats(&docx.formats);
    let content = docx.content();
    out.blocks(&content.blocks);
    out.notes("footnote", &content.footnotes);
    out.notes("endnote", &content.endnotes);
    out.notes("comment", &docx.notes("comments"));
    for section in docx.sections() {
        out.section(&section);
    }
    for part in docx.parts.keys().filter(|p| p.contains("header")) {
        out.line("part");
        out.put("name", quoted(part));
        out.blocks(&docx.part_blocks(part));
    }
    out.out
}

type Parts = Vec<(String, String)>;

fn zipped(parts: &Parts) -> Vec<u8> {
    let parts: Vec<(&str, &str)> = parts.iter().map(|(n, t)| (&**n, &**t)).collect();
    docs::package::build(&parts).expect("a file")
}

const NAMESPACES: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture" xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape" xmlns:wpg="http://schemas.microsoft.com/office/word/2010/wordprocessingGroup" xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math" xmlns:v="urn:schemas-microsoft-com:vml" xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart""#;

const PARTS: [(&str, &str); 10] = [
    (
        "styles",
        include_str!("../../tests/fixtures/interop/doc_files/styles.xml"),
    ),
    (
        "numbering",
        include_str!("../../tests/fixtures/interop/doc_files/numbering.xml"),
    ),
    (
        "settings",
        include_str!("../../tests/fixtures/interop/doc_files/settings.xml"),
    ),
    (
        "theme",
        include_str!("../../tests/fixtures/interop/doc_files/theme.xml"),
    ),
    (
        "footnotes",
        include_str!("../../tests/fixtures/interop/doc_files/footnotes.xml"),
    ),
    (
        "endnotes",
        include_str!("../../tests/fixtures/interop/doc_files/endnotes.xml"),
    ),
    (
        "comments",
        include_str!("../../tests/fixtures/interop/doc_files/comments.xml"),
    ),
    (
        "header",
        include_str!("../../tests/fixtures/interop/doc_files/header.xml"),
    ),
    (
        "footer",
        include_str!("../../tests/fixtures/interop/doc_files/footer.xml"),
    ),
    ("image", "not a picture"),
];

const BODIES: [(&str, &str); 6] = [
    (
        "text",
        include_str!("../../tests/fixtures/interop/doc_files/text.xml"),
    ),
    (
        "fields",
        include_str!("../../tests/fixtures/interop/doc_files/fields.xml"),
    ),
    (
        "lists",
        include_str!("../../tests/fixtures/interop/doc_files/lists.xml"),
    ),
    (
        "tables",
        include_str!("../../tests/fixtures/interop/doc_files/tables.xml"),
    ),
    (
        "drawings",
        include_str!("../../tests/fixtures/interop/doc_files/drawings.xml"),
    ),
    (
        "sections",
        include_str!("../../tests/fixtures/interop/doc_files/sections.xml"),
    ),
];

/// A document with this body and all of the other parts. `NS` stands for the namespaces.
fn document(body: &str) -> Parts {
    let part = |text: &str| text.trim_end().replace("NS", NAMESPACES);
    let mut parts: Parts = Vec::new();
    let mut relations = String::new();
    for (kind, text) in PARTS {
        let name = if kind == "image" {
            "image.png".into()
        } else {
            format!("{kind}.xml")
        };
        let _ = write!(
            relations,
            r#"<Relationship Id="r_{kind}" Type="{}/{kind}" Target="{name}"/>"#,
            docs::package::REL
        );
        parts.push((format!("word/{name}"), part(text)));
    }
    let _ = write!(
        relations,
        r#"<Relationship Id="r_link" Type="{}/hyperlink" Target="https://example.com/a?b=1&amp;c=2" TargetMode="External"/>"#,
        docs::package::REL
    );
    let types = r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Default Extension="png" ContentType="image/png"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#;
    let list = |items: &str| {
        format!(
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{items}</Relationships>"#
        )
    };
    let main = format!(
        r#"<Relationship Id="rId1" Type="{}/officeDocument" Target="word/document.xml"/>"#,
        docs::package::REL
    );
    parts.push(("[Content_Types].xml".into(), types.into()));
    parts.push(("_rels/.rels".into(), list(&main)));
    parts.push(("word/_rels/document.xml.rels".into(), list(&relations)));
    let text = part(&format!(
        "<w:document NS><w:body>{}</w:body></w:document>",
        body.trim_end()
    ));
    parts.push(("word/document.xml".into(), text));
    parts
}

fn parts_json(parts: &Parts) -> Value {
    parts.iter().map(|(n, t)| json!([n, t])).collect()
}

/// What is in documents with every kind of content.
#[test]
fn documents() {
    let shared = document("");
    let bodies: Vec<Value> = BODIES
        .iter()
        .map(|(name, body)| {
            let parts = document(body);
            let main = &parts.last().expect("the document").1;
            json!({ "name": name, "document": main, "read": dump(&zipped(&parts)) })
        })
        .collect();
    let shared = parts_json(&shared[..shared.len() - 1].to_vec());
    expect_json(
        AREA,
        "documents.json",
        &json!({ "parts": shared, "documents": bodies }),
    );
}

/// A number that depends on every byte.
fn hash(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Documents with other values and tags. Only a number is kept for each, as this is a lot of text.
#[test]
fn changed_documents() {
    const VALUES: [&str; 10] = [
        "-1",
        "0",
        "99999999999",
        "NaN",
        "",
        "1e30",
        "-2147483648",
        "65535",
        "inf",
        "7",
    ];
    let mut random = 0x1234_5678_u32;
    let mut next = |below: usize| {
        random ^= random << 13;
        random ^= random >> 17;
        random ^= random << 5;
        random as usize % below.max(1)
    };
    let mut all: Vec<Value> = Vec::new();
    for round in 0..600 {
        let mut parts = document(BODIES[round % BODIES.len()].1);
        // Mostly the document itself, or else one of the parts with formatting.
        let count = parts.len();
        let which = if round % 3 == 0 { next(4) } else { count - 1 };
        let text = &mut parts[which].1;
        let mut changes: Vec<Value> = Vec::new();
        for _ in 0..3 {
            let quotes: Vec<usize> = text.match_indices("=\"").map(|m| m.0 + 2).collect();
            let from = quotes[next(quotes.len())];
            let end = from + text[from..].find('"').unwrap_or(0);
            let tag = text[..from].rfind('<').unwrap_or(0);
            // Without the names of parts and namespaces a file is only damaged.
            if text[tag..].starts_with("<w:document") || text[tag..].contains("xmlns") {
                continue;
            }
            let (at, until, new) = match next(5) {
                0..=2 => (from, end, VALUES[next(VALUES.len())].to_owned()),
                3 => {
                    let close = tag + text[tag..].find('>').unwrap_or(0) + 1;
                    if !text[..close].ends_with("/>") {
                        continue;
                    }
                    (tag, close, String::new())
                }
                _ => {
                    let close = tag + text[tag..].find('>').unwrap_or(0) + 1;
                    if !text[..close].ends_with("/>") {
                        continue;
                    }
                    (close, close, text[tag..close].to_owned())
                }
            };
            text.replace_range(at..until, &new);
            changes.push(json!([at, until, new]));
        }
        let name = parts[which].0.clone();
        let read = dump(&zipped(&parts));
        all.push(json!([
            round % BODIES.len(),
            name,
            changes,
            format!("{:x}", hash(&read))
        ]));
        if let Ok(folder) = std::env::var("COWORK_KEEP_DUMPS") {
            std::fs::write(format!("{folder}/{round}"), read).expect("write");
        }
    }
    let lines: Vec<String> = all.iter().map(Value::to_string).collect();
    super::expect(
        AREA,
        "changed.json",
        format!("[\n{}\n]\n", lines.join(",\n")),
    );
}

#[test]
fn numbers() {
    const FORMATS: [&str; 16] = [
        "decimal",
        "decimalZero",
        "upperRoman",
        "lowerRoman",
        "upperLetter",
        "lowerLetter",
        "ordinal",
        "cardinalText",
        "ordinalText",
        "hex",
        "none",
        "bullet",
        "chicago",
        "decimalEnclosedParen",
        "numberInDash",
        "something",
    ];
    let values: Vec<i64> = (-2..=130)
        .chain([399, 1000, 1999, 4000, 5000, 99_999, i64::MAX, i64::MIN])
        .collect();
    let made: Vec<Value> = FORMATS
        .iter()
        .map(|f| {
            let texts: Vec<String> = values.iter().map(|v| format_number(*v, f)).collect();
            json!({ "format": f, "texts": texts })
        })
        .collect();
    let values: Vec<String> = values.iter().map(i64::to_string).collect();
    expect_json(
        AREA,
        "numbers.json",
        &json!({ "values": values, "formats": made }),
    );
}

/// The styles and the theme of new documents.
#[test]
fn looks() {
    let made: Vec<Value> = docs::look::LOOKS
        .iter()
        .map(|look| {
            let keys = docs::look::NEW_DOCUMENT.iter().chain(&["annotationtext", "annotationreference", "strong", "emphasis", "nothing"]);
            let styles: Vec<Value> = keys.map(|k| json!([k, look.style(k)])).collect();
            json!({ "name": look.name, "defaults": look.defaults(), "theme": look.theme(), "styles": styles })
        })
        .collect();
    expect_json(AREA, "looks.json", &made);
}

/// Makes the same structures as `wml_interop_tests.blood`: every value is from the next random number.
struct Maker {
    random: u32,
    media: Media,
    pictures: Vec<usize>,
}

const LENGTHS: [i32; 14] = [
    0,
    1,
    -1,
    5,
    120,
    240,
    720,
    1440,
    -360,
    9000,
    31_680,
    40_000,
    i32::MAX,
    i32::MIN,
];
const TEXTS: [&str; 10] = [
    "Plain words",
    "a & b <c> \"d\"",
    "Ünï 漢字 😀",
    "x\ty\nz\u{c}p\u{b}q",
    "\u{ad}soft\u{2011}hard",
    "",
    " ",
    "\u{1}bad\u{fffe}\u{ffff}ok\u{ef00}",
    "PAGE \\* MERGEFORMAT",
    "'quotes' ]]>",
];
const STYLES: [&str; 6] = ["single", "double", "nil", "dotted", "thick", "wave"];
const ALIGNS: [&str; 5] = ["left", "center", "right", "both", "outside"];
const PRESETS: [&str; 4] = ["rect", "ellipse", "roundRect", "flowChartPredefinedProcess"];

impl Maker {
    fn next(&mut self, below: usize) -> usize {
        self.random ^= self.random << 13;
        self.random ^= self.random >> 17;
        self.random ^= self.random << 5;
        self.random as usize % below
    }

    fn some(&mut self) -> bool {
        self.next(4) == 0
    }

    fn pick(&mut self, list: &[&'static str]) -> &'static str {
        list[self.next(list.len())]
    }

    fn length(&mut self) -> i32 {
        LENGTHS[self.next(LENGTHS.len())]
    }

    fn maybe<T>(&mut self, make: impl FnOnce(&mut Self) -> T) -> Option<T> {
        self.some().then(|| make(self))
    }

    fn flag(&mut self) -> Option<bool> {
        self.maybe(|m| m.next(2) == 1)
    }

    fn small(&mut self) -> u16 {
        [0, 1, 2, 8, 24, 50, 100, 5000][self.next(8)]
    }

    fn paint(&mut self) -> Paint {
        match self.next(3) {
            0 => Paint::Auto,
            n => Paint::Rgb([n as u8, 0xa0, 0xff]),
        }
    }

    fn border(&mut self) -> wml::Border {
        wml::Border {
            style: self.pick(&STYLES),
            size: self.small().min(255) as u8,
            space: self.small().min(255) as u8,
            color: self.paint(),
            shadow: self.some(),
        }
    }

    fn edges(&mut self) -> Edges {
        Edges {
            top: self.maybe(Self::border),
            left: self.maybe(Self::border),
            bottom: self.maybe(Self::border),
            right: self.maybe(Self::border),
            inside_h: self.maybe(Self::border),
            inside_v: self.maybe(Self::border),
        }
    }

    fn shade(&mut self) -> Shade {
        Shade {
            pattern: shade_name(self.next(70) as u16),
            front: self.paint(),
            back: self.paint(),
        }
    }

    fn name(&mut self) -> Arc<str> {
        self.pick(&TEXTS).into()
    }

    fn chars(&mut self) -> Chars {
        Chars {
            style: self.maybe(Self::name),
            fonts: Fonts {
                latin: self.maybe(Self::name),
                other: self.maybe(Self::name),
                east_asia: self.maybe(Self::name),
                complex: self.maybe(Self::name),
            },
            bold: self.flag(),
            bold_complex: self.flag(),
            italic: self.flag(),
            italic_complex: self.flag(),
            caps: self.flag(),
            small_caps: self.flag(),
            strike: self.flag(),
            double_strike: self.flag(),
            outline: self.flag(),
            shadow: self.flag(),
            emboss: self.flag(),
            imprint: self.flag(),
            hidden: self.flag(),
            color: self.maybe(Self::paint),
            spacing: self.maybe(Self::length),
            scale: self.maybe(Self::small),
            kern: self.maybe(Self::small),
            raised: self.maybe(Self::length),
            size: self.maybe(Self::small),
            size_complex: self.maybe(Self::small),
            highlight: self.maybe(|m| highlight_name(m.next(20) as u8)),
            underline: self.maybe(|m| m.pick(&STYLES)),
            underline_color: self.maybe(Self::paint),
            border: self.maybe(Self::border),
            shade: self.maybe(Self::shade),
            vertical: self.maybe(|_| "superscript"),
            rtl: self.flag(),
            language: self.maybe(Self::name),
        }
    }

    fn position(&mut self) -> Result<i32, &'static str> {
        if self.some() {
            Err(self.pick(&ALIGNS))
        } else {
            Ok(self.length())
        }
    }

    fn height(&mut self) -> (i32, bool) {
        (self.length(), self.some())
    }

    /// A size, which Rust also writes when it is below zero. Word doesn't open such a file, and Blood writes 0.
    fn room(&mut self) -> i32 {
        self.length().max(0)
    }

    fn frame(&mut self) -> Frame {
        Frame {
            width: self.maybe(Self::room),
            height: self.maybe(|m| (m.room(), m.some())),
            x: self.maybe(Self::position),
            y: self.maybe(Self::position),
            horizontal: self.maybe(|_| "page"),
            vertical: self.maybe(|_| "text"),
            wrap: self.maybe(|_| "around"),
            space_h: self.maybe(Self::room),
            space_v: self.maybe(Self::room),
            drop_cap: self.maybe(|m| (m.next(12) as u8, m.some())),
        }
    }

    fn para(&mut self) -> wml::Para {
        wml::Para {
            style: self.maybe(Self::name),
            keep_next: self.flag(),
            keep_lines: self.flag(),
            page_break_before: self.flag(),
            frame: self.maybe(Self::frame),
            widow_control: self.flag(),
            list: self.maybe(|m| (m.next(4) as u32, m.next(12) as u8)),
            no_line_numbers: self.flag(),
            borders: self.edges(),
            shade: self.maybe(Self::shade),
            tabs: (0..self.next(4))
                .map(|_| wml::Tab {
                    position: self.length(),
                    align: self.pick(&ALIGNS),
                    leader: self.pick(&["none", "dot"]),
                })
                .collect(),
            no_hyphens: self.flag(),
            rtl: self.flag(),
            before: self.maybe(Self::length),
            after: self.maybe(Self::length),
            before_auto: self.flag(),
            after_auto: self.flag(),
            line: self.maybe(|m| (m.length(), m.pick(&["auto", "exact"]))),
            left: self.maybe(Self::length),
            right: self.maybe(Self::length),
            first: self.maybe(Self::length),
            contextual: self.flag(),
            mirror: self.flag(),
            align: self.maybe(|m| m.pick(&ALIGNS)),
            outline: self.maybe(|m| m.next(12) as u8),
        }
    }

    fn change(&mut self) -> wml::Change {
        let mut stamp = || {
            self.maybe(|m| {
                Arc::new(Stamp {
                    author: m.pick(&TEXTS).into(),
                    date: m.maybe(|_| "2020-01-31T12:00:00Z".into()),
                })
            })
        };
        wml::Change {
            inserted: stamp(),
            deleted: stamp(),
        }
    }

    fn look(&mut self) -> wml::Look {
        let chars = self.chars();
        wml::Look::new(&chars, self.change())
    }

    fn sides<T>(&mut self, mut make: impl FnMut(&mut Self) -> T) -> [T; 4] {
        [make(self), make(self), make(self), make(self)]
    }

    fn emu(&mut self) -> i64 {
        i64::from(self.length()) * 100
    }

    fn drawing(&mut self, depth: usize, story: &mut Story) -> Drawing {
        let content = match self.next(if depth < 3 { 4 } else { 2 }) {
            0 => Content::Picture {
                media: {
                    let at = self.next(self.pictures.len());
                    self.pictures[at]
                },
                crop: if self.some() {
                    self.sides(Self::length)
                } else {
                    [0; 4]
                },
            },
            1 | 2 => Content::Shape(wml::Shape {
                preset: self.pick(&PRESETS),
                fill: self.maybe(|_| [1, 2, 0xee]),
                line: self.maybe(|m| ([0xff, 0, 0], m.emu())),
                dash: self.maybe(|_| "dash"),
                text: self.maybe(|m| {
                    let inner = m.story(story.next_id(), 6, depth + 1);
                    story.take_in(inner)
                }),
                insets: self.sides(Self::emu),
                align: self.pick(&["t", "ctr"]),
            }),
            _ => {
                let count = self.next(3);
                Content::Group(
                    (0..count)
                        .map(|_| (self.emu(), self.emu(), self.drawing(depth + 1, story)))
                        .collect(),
                )
            }
        };
        let mut out = Drawing::new(self.emu(), self.emu(), content);
        out.rotation = self.length();
        out.flip = (self.some(), self.some());
        out.name = self.pick(&TEXTS).into();
        out.alt = self.pick(&TEXTS).into();
        out.anchor = self.maybe(|m| wml::Anchor {
            horizontal: m.place(),
            vertical: m.place(),
            wrap: m.pick(&["None", "Square", "Tight", "Through", "TopAndBottom"]),
            side: "largest",
            behind: m.some(),
            distance: m.sides(Self::emu),
            order: m.next(1000) as u32,
            locked: m.some(),
        });
        out
    }

    fn place(&mut self) -> wml::Place {
        wml::Place {
            from: self.pick(&["page", "column"]),
            position: if self.some() {
                wml::Position::Align(self.pick(&ALIGNS))
            } else {
                wml::Position::Offset(self.emu())
            },
        }
    }

    fn row(&mut self) -> wml::Row {
        let count = self.next(5);
        let mut row = wml::Row {
            left: self.length(),
            cells: (0..count)
                .map(|_| wml::Cell {
                    width: self.length(),
                    merged_left: self.some(),
                    merged_down: self.flag(),
                    borders: self.edges(),
                    shade: self.maybe(Self::shade),
                    align: self.maybe(|_| "center"),
                    flow: self.maybe(|_| "btLr"),
                    margins: self.sides(|m| m.maybe(Self::length)),
                    no_wrap: self.some(),
                })
                .collect(),
            height: self.maybe(Self::height),
            header: self.some(),
            cant_split: self.some(),
            ..wml::Row::default()
        };
        row.table.align = self.maybe(|m| m.pick(&ALIGNS));
        row.table.borders = self.edges();
        row.table.margins = self.sides(|m| m.maybe(Self::length));
        row.table.float = self.maybe(|m| FloatingTable {
            horizontal: "margin",
            vertical: "page",
            x: m.maybe(Self::position),
            y: m.maybe(Self::position),
            distance: m.sides(Self::length),
        });
        row.table.rtl = self.some();
        row.table.autofit = self.some();
        row.table.percent = self.maybe(Self::length);
        row.table.spacing = self.maybe(Self::length);
        row.change = self.change();
        row
    }

    fn story(&mut self, next_id: u32, steps: usize, depth: usize) -> Finished {
        let mut story = Story::new(next_id);
        let looks = [wml::Look::default(), self.look(), self.look()];
        let mut tables = 0;
        for _ in 0..steps {
            let look = &looks[self.next(3)];
            match self.next(20) {
                0..=4 => story.text(self.pick(&TEXTS), look),
                5 => story.symbol(self.pick(&TEXTS), self.next(65_536) as u16, look),
                6 => story.begin_field(look),
                7 => story.separate_field(look),
                8 => story.end_field(look),
                9 => story.note_reference(self.some(), self.next(5), self.some(), look),
                10 => story.note_mark(self.some(), look),
                11 => {
                    let id = self.next(5);
                    story.begin_comment(id);
                    story.end_comment(id);
                    story.comment_reference(id);
                }
                12 => {
                    let id = self.next(5);
                    story.begin_bookmark(id, self.pick(&TEXTS));
                    story.end_bookmark(id);
                }
                13 if depth < 3 => {
                    let drawing = self.drawing(depth, &mut story);
                    story.drawing(&drawing, look);
                }
                14 => {
                    let most = if self.some() { 14 } else { 3 };
                    tables = self.next(most);
                }
                15 | 16 => story.end_cell(tables),
                17 => story.end_row(tables, self.row()),
                _ => {
                    let para = self.para();
                    let section = self.maybe(|m| m.section(0).xml());
                    story.end_para(tables, &para, look, section.as_deref());
                }
            }
        }
        story.finish()
    }

    fn section(&mut self, bands: usize) -> wml::Section {
        wml::Section {
            start: self.pick(&["nextPage", "continuous"]),
            width: self.length(),
            height: self.length(),
            landscape: self.some(),
            margins: self.sides(Self::length),
            header: self.length(),
            footer: self.length(),
            gutter: self.length(),
            borders: self.edges(),
            borders_from_page: self.some(),
            borders_on: "firstPage",
            line_numbers: self.maybe(|m| (m.small(), m.small(), m.length(), "newPage")),
            page_format: self.maybe(|m| number_format(m.next(70) as u8)),
            page_start: self.maybe(|m| u32::from(m.small())),
            columns: self.next(4) as u16,
            column_gap: self.length(),
            uneven: (0..self.next(4))
                .map(|_| (self.length(), self.length()))
                .collect(),
            column_line: self.some(),
            title_page: self.some(),
            vertical: self.maybe(|_| "center"),
            rtl: self.some(),
            grid: self.maybe(|m| ("lines", m.length())),
            footnote_format: self.maybe(|_| "lowerRoman"),
            endnote_format: self.maybe(|_| "chicago"),
            bands: (0..bands)
                .map(|i| (self.some(), self.pick(&["default", "first", "even"]), i))
                .collect(),
        }
    }

    fn list_level(&mut self) -> ListLevel {
        ListLevel {
            start: self.length(),
            format: number_format(self.next(70) as u8),
            text: self.pick(&TEXTS).into(),
            follow: self.pick(&["tab", "space"]),
            align: self.pick(&ALIGNS),
            legal: self.some(),
            restart: self.maybe(|m| m.next(12) as u8),
            style: self.maybe(Self::name),
            para: self.para(),
            chars: self.chars(),
        }
    }

    fn parts(&mut self) -> wml::Parts {
        let body = self.story(0, 60, 0);
        let count = self.next(3);
        let mut next_id = body.next_id;
        let mut story = |m: &mut Self| {
            let made = m.story(next_id, 10, 1);
            next_id = made.next_id;
            made
        };
        let bands: Vec<_> = (0..count).map(|_| (self.some(), story(self))).collect();
        let footnotes = (0..self.next(3))
            .map(|_| wml::Note { text: story(self) })
            .collect();
        let endnotes = (0..self.next(3))
            .map(|_| wml::Note { text: story(self) })
            .collect();
        let comments = (0..self.next(3))
            .map(|_| wml::Comment {
                by: Stamp {
                    author: self.pick(&TEXTS).into(),
                    date: self.maybe(|_| "2020".into()),
                },
                initials: self.pick(&TEXTS).into(),
                text: story(self),
            })
            .collect();
        wml::Parts {
            body,
            section: self.section(count).xml(),
            chars: self.chars(),
            styles: (0..self.next(4))
                .map(|_| wml::Style {
                    kind: if self.some() {
                        StyleKind::Character
                    } else {
                        StyleKind::Paragraph
                    },
                    id: self.name(),
                    name: self.pick(&TEXTS).into(),
                    based_on: self.maybe(Self::name),
                    next: self.maybe(Self::name),
                    is_default: self.some(),
                    para: self.para(),
                    chars: self.chars(),
                })
                .collect(),
            lists: (0..self.next(3))
                .map(|_| List {
                    levels: (0..self.next(11)).map(|_| self.list_level()).collect(),
                })
                .collect(),
            list_uses: (0..self.next(4))
                .map(|_| ListUse {
                    list: self.next(3),
                    changes: (0..self.next(3))
                        .map(|_| {
                            let level = self.next(11) as u8;
                            (
                                level,
                                self.maybe(Self::length),
                                self.maybe(Self::list_level),
                            )
                        })
                        .collect(),
                })
                .collect(),
            bands,
            footnotes,
            endnotes,
            comments,
            media: std::mem::take(&mut self.media),
            tab_width: self.maybe(Self::length),
            even_and_odd: self.some(),
            mirror_margins: self.some(),
            track_changes: self.some(),
            gutter_at_top: self.some(),
            note_formats: [self.maybe(|_| "chicago"), self.maybe(|_| "decimal")],
            properties: wml::Properties {
                title: self.pick(&TEXTS).into(),
                author: self.pick(&TEXTS).into(),
                subject: self.pick(&TEXTS).into(),
                keywords: self.pick(&TEXTS).into(),
            },
            macros: self.maybe(|m| wml::Macros {
                project: b"project".to_vec(),
                data: "<data/>".into(),
                keys: m.maybe(|_| "<keys/>".into()),
            }),
        }
    }
}

const PICTURES: [&[u8]; 9] = [
    b"\x89PNG one",
    b"\xff\xd8\xff two",
    b"GIF89a",
    b"BM",
    b"II*\0",
    b"MM\0*",
    b"\xd7\xcd\xc6\x9a",
    b"\x02\0\x09\0",
    b"what",
];

/// All parts of a file, one after another.
fn parts_text(file: &[u8]) -> String {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(file)).expect("a file");
    let mut out = Vec::new();
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).expect("an entry");
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut entry, &mut bytes).expect("bytes");
        out.push(format!(
            "== {}\n{}\n",
            entry.name().expect("a name"),
            String::from_utf8_lossy(&bytes)
        ));
    }
    // Their order in the file doesn't matter.
    out.sort();
    out.concat()
}

/// A dump without the fields that text is in: Blood ends those that began in an earlier paragraph.
fn without_fields(dump: &str) -> String {
    let mut out = String::new();
    let mut rest = dump;
    while let Some(at) = rest.find(" field=\"") {
        out += &rest[..at];
        rest = &rest[at + 8..];
        let mut is_escaped = false;
        let end = rest.find(|c| {
            let ends = c == '"' && !is_escaped;
            is_escaped = c == '\\' && !is_escaped;
            ends
        });
        rest = &rest[end.map_or(rest.len(), |end| end + 1)..];
    }
    out + rest
}

/// What `wml` writes for random structures.
#[test]
fn written_documents() {
    let mut full = Vec::new();
    let mut hashes = Vec::new();
    for seed in 1..=300_u32 {
        let mut maker = Maker {
            random: seed.wrapping_mul(0x9e37_79b9),
            media: Media::default(),
            pictures: Vec::new(),
        };
        for picture in PICTURES {
            let added = maker.media.add(picture.to_vec());
            assert_eq!(maker.media.add(picture.to_vec()), added);
            maker.pictures.extend(added);
        }
        // A picture that isn't there.
        maker.pictures.push(77);
        let own = maker.chars();
        let (style, run) = (maker.chars(), maker.chars());
        let mut layers = wml::text_beyond(&own, &style, Some(&run)).xml();
        layers += &wml::text_beyond(&own, &style, None).xml();
        layers += &wml::text_over(own, &style).xml();
        let (own, style) = (maker.para(), maker.para());
        layers += &wml::para_over(own.clone(), &style).xml();
        // Rust forgets that the indents are mirrored.
        let plain = |p: &wml::Para| wml::Para {
            mirror: None,
            ..p.clone()
        };
        layers += &wml::para_beyond(&plain(&own), &plain(&style)).xml();
        let file = maker.parts().build().expect("a file");
        let text = format!("{layers}\n{}", parts_text(&file));
        let read = dump(&file);
        hashes.push(format!(
            "{:x} {:x}",
            hash(&text),
            hash(&without_fields(&read))
        ));
        if seed <= 3 {
            full.push(text.clone());
        }
        if let Ok(folder) = std::env::var("COWORK_KEEP_DUMPS") {
            std::fs::write(format!("{folder}/w{seed}"), text).expect("write");
            std::fs::write(format!("{folder}/r{seed}"), read).expect("write");
        }
    }
    expect_json(
        AREA,
        "written.json",
        &json!({ "hashes": hashes, "first": full }),
    );
}

/// What `.doc` and `.rtf` files have in common.
#[test]
fn older_names() {
    let hex = |b: &[u8]| b.iter().map(|b| format!("{b:02x}")).collect::<String>();
    let mut used = std::collections::HashSet::new();
    let names = [
        "heading 1",
        "Heading 1",
        "heading-1",
        "",
        "漢字 über",
        "éa",
        "a.b c",
        "  ",
        "Style",
        "x2",
        "x",
        "x",
        "Heading 12",
    ];
    let ids: Vec<Value> = names
        .iter()
        .map(|n| json!([n, &*wml::style_id(n, &mut used)]))
        .collect();
    let dates: Vec<Value> = [
        0,
        u32::MAX,
        0x07c1_0a4d,
        0x1234_5678,
        0x0011_0840,
        0x08c1_ffff,
        0x7fd1_1841,
    ]
    .iter()
    .map(|d| json!([d, wml::date(*d)]))
    .collect();
    let mut bitmaps: Vec<Vec<u8>> = vec![
        b"BM123".to_vec(),
        vec![12, 0, 0, 0, 1, 0, 1, 0, 1, 0, 8, 0],
        vec![1; 30],
        vec![],
    ];
    for (depth, packing, colors) in [
        (8, 0, 0),
        (4, 0, 16),
        (24, 0, 0),
        (16, 3, 0),
        (1, 0, 9999),
        (32, 0, 70000),
    ] {
        let mut head = vec![0_u8; 44];
        head[0] = 40;
        head[14] = depth;
        head[16] = packing;
        head[32..36].copy_from_slice(&u32::to_le_bytes(colors));
        bitmaps.push(head);
    }
    let bitmaps: Vec<Value> = bitmaps
        .iter()
        .map(|b| json!([hex(b), wml::bitmap_file(b).map(|b| hex(&b))]))
        .collect();
    let placed = [
        wml::placeable(b"abc", [0, 0, 100, 200], 1440),
        wml::placeable(b"", [-40_000, 40_000, i32::MIN, i32::MAX], 0),
        wml::placeable(b"x", [-1, -2, 3, 4], 1 << 40),
    ];
    let numbers =
        |name: fn(u16) -> &'static str, count: u16| (0..count).map(name).collect::<Vec<_>>();
    let plain = ["embed", "FormCheckBox", "PAGE", ""].map(wml::is_plain_field);
    let made = json!({
        "ids": ids,
        "dates": dates,
        "bitmaps": bitmaps,
        "placeable": placed.iter().map(|p| hex(p)).collect::<Vec<_>>(),
        "shades": numbers(shade_name, 70),
        "highlights": numbers(|n| highlight_name(n as u8), 20),
        "formats": numbers(|n| number_format(n as u8), 256),
        "presets": numbers(wml::preset, 210),
        "across": numbers(|n| wml::across(Some(n.into())).unwrap_or(""), 7),
        "down": numbers(|n| wml::down(Some(n.into())).unwrap_or(""), 7),
        "plain": plain,
    });
    expect_json(AREA, "older.json", &made);
}
