//! Fixtures for `blood/doc_layout`: documents, and what is on their pages. See [`super`].
//!
//! All text is in the bundled Noto Sans, so that both sides have the same font.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::{Cursor, Write as _};

use serde_json::Value;

use super::expect;
use crate::docs::Docx;
use crate::docs::layout::{self, BoxKind, Options, Pages, PlacedPage, TextLine};
use crate::render::{Color, Fill, Op, Path, Rect, Transform};

const AREA: &str = "doc_layout";
const NAMESPACES: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture" xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape" xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" xmlns:v="urn:schemas-microsoft-com:vml""#;
const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

/// Writes pages as lines of text. The Blood tests write the same and compare word by word, numbers with a tolerance.
#[derive(Default)]
struct Dump {
    out: String,
    /// The paragraphs and tables in the order in which they are first seen, as their names differ.
    blocks: HashMap<String, usize>,
}

fn n(value: f32) -> String {
    let short = (f64::from(value) * 100.0).round() / 100.0;
    format!("{:.2}", if short == 0.0 { 0.0 } else { short })
}

fn hex(c: Color) -> String {
    format!("{:02x}{:02x}{:02x}{:02x}", c.r, c.g, c.b, c.a)
}

fn rect(r: Rect) -> String {
    [r.x, r.y, r.w, r.h].map(n).join(" ")
}

fn bounds(path: &Path) -> String {
    let b = path.bounds();
    [b.left(), b.top(), b.right(), b.bottom()].map(n).join(" ")
}

fn transform(t: Transform) -> String {
    [t.sx, t.ky, t.kx, t.sy, t.tx, t.ty].map(n).join(" ")
}

fn hash(h: u64, id: u32) -> u64 {
    (h ^ u64::from(id)).wrapping_mul(0x0100_0000_01b3)
}

/// Glyphs on one line in one look, however many runs they are in.
struct Glyphs {
    look: String,
    y: f32,
    first: f32,
    last: f32,
    count: usize,
    ids: u64,
}

impl Dump {
    fn block(&mut self, id: &str) -> usize {
        let next = self.blocks.len();
        *self.blocks.entry(id.to_owned()).or_insert(next)
    }

    fn glyphs(&mut self, glyphs: Option<Glyphs>) {
        if let Some(g) = glyphs {
            let place = [g.y, g.first, g.last].map(n).join(" ");
            let _ = writeln!(self.out, "g {} {place} {} {}", g.look, g.count, g.ids);
        }
    }

    fn ops(&mut self, ops: &[Op]) {
        let mut open: Option<Glyphs> = None;
        for op in ops {
            if let Op::Glyphs(run) = op {
                // The words in gray boxes are in a font of this computer.
                if run.size == 9.0 && run.color == Color::rgb(110, 110, 110) {
                    self.glyphs(open.take());
                    self.out.push_str("label\n");
                    continue;
                }
                let look = format!(
                    "{} {} {}",
                    run.face.family.replace(' ', "_"),
                    hex(run.color),
                    n(run.size)
                );
                for g in &run.glyphs {
                    let (x, y) = (run.x + g.x, run.y + g.y);
                    match &mut open {
                        Some(o) if o.look == look && (o.y - y).abs() < 0.01 => {
                            o.last = x;
                            o.count += 1;
                            o.ids = hash(o.ids, g.id);
                        }
                        _ => {
                            self.glyphs(open.take());
                            open = Some(Glyphs {
                                look: look.clone(),
                                y,
                                first: x,
                                last: x,
                                count: 1,
                                ids: hash(0xcbf2_9ce4_8422_2325, g.id),
                            });
                        }
                    }
                }
                continue;
            }
            self.glyphs(open.take());
            match op {
                Op::Path {
                    path, fill, stroke, ..
                } => {
                    let fill = match fill {
                        Some(Fill::Solid(c)) => hex(*c),
                        Some(_) => "other".into(),
                        None => "none".into(),
                    };
                    let _ = write!(self.out, "path {} fill {fill}", bounds(path));
                    if let Some(s) = stroke {
                        let dash: Vec<_> = s.dash.iter().map(|d| n(*d)).collect();
                        let _ = write!(self.out, " stroke {} {}", hex(s.color), n(s.width));
                        let _ = write!(self.out, " dash {}", dash.join(" "));
                    }
                    self.out.push('\n');
                }
                Op::Image {
                    image,
                    rect: r,
                    crop,
                    opacity,
                } => {
                    let crop = crop.map_or("whole".into(), rect);
                    let (w, h) = (image.width, image.height);
                    let _ = writeln!(
                        self.out,
                        "picture {w} {h} {} {crop} {}",
                        rect(*r),
                        n(*opacity)
                    );
                }
                Op::Group {
                    transform: t,
                    clip,
                    opacity,
                    ops,
                } => {
                    let clip = clip.as_ref().map_or("none".into(), bounds);
                    let _ = writeln!(
                        self.out,
                        "group {} clip {clip} {}",
                        transform(*t),
                        n(*opacity)
                    );
                    self.ops(ops);
                    self.out.push_str("end\n");
                }
                Op::Link { rect: r, url } => {
                    let _ = writeln!(self.out, "link {} {url}", rect(*r));
                }
                _ => self.out.push_str("other\n"),
            }
        }
        self.glyphs(open);
    }

    fn line(&mut self, l: &TextLine, is_every: bool) {
        let block = self.block(&l.block);
        let last = u8::from(l.last);
        let _ = write!(
            self.out,
            "line {block} {} {} {} {} {last}",
            l.start,
            l.end,
            rect(l.rect),
            n(l.baseline)
        );
        let count = l.carets.len();
        for (i, (at, x)) in l.carets.iter().enumerate() {
            if is_every || i == 0 || i + 1 == count {
                let _ = write!(self.out, " {at} {}", n(*x));
            }
        }
        self.out.push('\n');
    }

    fn page(&mut self, p: &PlacedPage, is_every: bool) {
        let size = [p.page.width, p.page.height].map(n).join(" ");
        let _ = writeln!(self.out, "page {} {} {size}", p.index, p.number);
        self.ops(&p.page.ops);
        for l in &p.lines {
            self.line(l, is_every);
        }
        for b in &p.boxes {
            let block = self.block(&b.block);
            let kind = match b.kind {
                BoxKind::Object(i) => format!("object {i}"),
                BoxKind::Cell(r, c) => format!("cell {r} {c}"),
            };
            let _ = writeln!(self.out, "box {block} {kind} {}", rect(b.rect));
        }
    }
}

fn dump(file: &[u8], show_changes: bool, is_every: bool) -> String {
    let docx = Docx::open(file).expect("a document");
    let options = Options {
        show_changes,
        places: true,
        ..Options::default()
    };
    let placed = layout::lay_out(&docx, options);
    let mut d = Dump::default();
    let _ = writeln!(d.out, "total {}", placed.total);
    for note in &placed.notes {
        let _ = writeln!(d.out, "note {note}");
    }
    let starts = Pages::all(&docx, options).starts();
    d.out.push_str("starts");
    for block in docx.body_blocks() {
        match starts.get(block.id()) {
            Some(page) => {
                let _ = write!(d.out, " {page}");
            }
            None => d.out.push_str(" -"),
        }
    }
    d.out.push('\n');
    for page in &placed.pages {
        d.page(page, is_every);
    }
    d.out
}

type Parts = Vec<(String, Vec<u8>)>;

fn zipped(parts: &Parts) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for (name, bytes) in parts {
        zip.start_file(name.as_str(), options).expect("a part");
        zip.write_all(bytes).expect("a part");
    }
    zip.finish().expect("a file").into_inner()
}

/// Every font by its name in a document becomes the one that both sides have.
fn with_one_font(text: &str) -> String {
    let mut text = text.to_owned();
    for name in [
        "typeface=\"",
        "w:ascii=\"",
        "w:hAnsi=\"",
        "w:cs=\"",
        "w:eastAsia=\"",
    ] {
        let mut out = String::new();
        let mut rest = text.as_str();
        while let Some(at) = rest.find(name) {
            let from = at + name.len();
            let len = rest[from..].find('"').unwrap_or(0);
            out.push_str(&rest[..from]);
            out.push_str("Noto Sans");
            rest = &rest[from + len..];
        }
        out.push_str(rest);
        text = out;
    }
    text
}

const STYLES: &str = r#"<w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:ascii="Noto Sans" w:hAnsi="Noto Sans" w:cs="Noto Sans" w:eastAsia="Noto Sans"/><w:sz w:val="20"/></w:rPr></w:rPrDefault><w:pPrDefault><w:pPr><w:spacing w:after="120" w:line="264" w:lineRule="auto"/></w:pPr></w:pPrDefault></w:docDefaults><w:style w:type="paragraph" w:default="1" w:styleId="Normal"/><w:style w:type="paragraph" w:styleId="Head"><w:pPr><w:keepNext/><w:keepLines/><w:spacing w:before="240" w:after="60"/></w:pPr><w:rPr><w:b/><w:color w:val="1F497D"/><w:sz w:val="30"/></w:rPr></w:style><w:style w:type="paragraph" w:styleId="Tight"><w:pPr><w:contextualSpacing/><w:spacing w:before="100" w:after="100"/></w:pPr></w:style><w:style w:type="table" w:styleId="Lines"><w:tblPr><w:tblBorders><w:top w:val="single" w:sz="8" w:color="0000FF"/><w:left w:val="single" w:sz="4" w:color="000000"/><w:bottom w:val="double" w:sz="6" w:color="FF0000"/><w:right w:val="single" w:sz="4" w:color="000000"/><w:insideH w:val="dotted" w:sz="4" w:color="008000"/><w:insideV w:val="dashed" w:sz="4" w:color="808080"/></w:tblBorders><w:tblCellMar><w:left w:w="100" w:type="dxa"/><w:right w:w="60" w:type="dxa"/><w:top w:w="30" w:type="dxa"/></w:tblCellMar></w:tblPr></w:style>"#;
const NUMBERING: &str = r#"<w:abstractNum w:abstractNumId="1"><w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%1."/><w:lvlJc w:val="left"/><w:pPr><w:ind w:left="720" w:hanging="360"/></w:pPr></w:lvl><w:lvl w:ilvl="1"><w:start w:val="1"/><w:numFmt w:val="lowerRoman"/><w:lvlText w:val="%1.%2)"/><w:lvlJc w:val="right"/><w:pPr><w:ind w:left="1440" w:hanging="300"/></w:pPr><w:rPr><w:b/><w:sz w:val="28"/></w:rPr></w:lvl><w:lvl w:ilvl="2"><w:start w:val="1"/><w:numFmt w:val="upperLetter"/><w:suff w:val="space"/><w:lvlText w:val="(%3)"/><w:lvlJc w:val="center"/><w:pPr><w:ind w:left="2000" w:hanging="200"/></w:pPr></w:lvl></w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="1"/></w:num>"#;
const HEADER: &str = r#"<w:p><w:r><w:t xml:space="preserve">A header, page </w:t></w:r><w:fldSimple w:instr=" PAGE "><w:r><w:t>9</w:t></w:r></w:fldSimple><w:r><w:t xml:space="preserve"> of </w:t></w:r><w:fldSimple w:instr=" NUMPAGES "><w:r><w:t>99</w:t></w:r></w:fldSimple></w:p>"#;
const FOOTER: &str = r#"<w:tbl><w:tblPr><w:tblStyle w:val="Lines"/></w:tblPr><w:tblGrid><w:gridCol w:w="3000"/><w:gridCol w:w="3000"/></w:tblGrid><w:tr><w:tc><w:p><w:r><w:t>Left</w:t></w:r></w:p></w:tc><w:tc><w:p><w:pPr><w:jc w:val="right"/></w:pPr><w:r><w:t>Right</w:t></w:r></w:p></w:tc></w:tr></w:tbl><w:p><w:pPr><w:jc w:val="center"/></w:pPr><w:fldSimple w:instr=" PAGE \* ROMAN "><w:r><w:t>9</w:t></w:r></w:fldSimple></w:p>"#;

fn filled(text: &str) -> String {
    text.replace("NS", NAMESPACES)
}

/// A document with this body, and parts of each kind.
fn document(body: &str) -> Parts {
    let note = |id: usize, text: &str| {
        format!(
            r#"<w:footnote w:id="{id}"><w:p><w:r><w:rPr><w:vertAlign w:val="superscript"/></w:rPr><w:footnoteRef/></w:r>{}</w:p></w:footnote>"#,
            run(text)
        )
    };
    let notes = [
        note(1, " A short note."),
        note(2, &format!(" {}", words(60, 2))),
        note(3, &format!(" {}", words(500, 3))),
    ]
    .concat();
    let ends = format!(
        r#"<w:endnote w:id="1"><w:p><w:r><w:endnoteRef/></w:r>{}</w:p></w:endnote><w:endnote w:id="2"><w:p>{}</w:p></w:endnote>"#,
        run(" The first endnote."),
        run(&words(40, 4))
    );
    let mut parts: Parts = Vec::new();
    let mut relations = String::new();
    for (kind, tag, inner) in [
        ("styles", "styles", STYLES),
        ("numbering", "numbering", NUMBERING),
        ("header", "hdr", HEADER),
        ("footer", "ftr", FOOTER),
        ("footnotes", "footnotes", &notes),
        ("endnotes", "endnotes", &ends),
    ] {
        let text = filled(&format!("<w:{tag} NS>{inner}</w:{tag}>"));
        parts.push((format!("word/{kind}.xml"), text.into_bytes()));
        let _ = write!(
            relations,
            r#"<Relationship Id="{kind}" Type="{REL}/{kind}" Target="{kind}.xml"/>"#
        );
    }
    let mut image = tiny_skia::Pixmap::new(6, 4).expect("a picture");
    for (i, p) in image.pixels_mut().iter_mut().enumerate() {
        let (red, green) = ((i % 6 * 50) as u8, (i / 6 * 80) as u8);
        *p = tiny_skia::PremultipliedColorU8::from_rgba(red, green, 120, 255).expect("a color");
    }
    parts.push((
        "word/image.png".into(),
        image.encode_png().expect("a picture"),
    ));
    let _ = write!(
        relations,
        r#"<Relationship Id="image" Type="{REL}/image" Target="image.png"/>"#
    );
    let list = |items: &str| {
        format!(
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{items}</Relationships>"#
        )
    };
    let main = format!(
        r#"<Relationship Id="rId1" Type="{REL}/officeDocument" Target="word/document.xml"/>"#
    );
    let types = r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Default Extension="png" ContentType="image/png"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#;
    parts.push(("[Content_Types].xml".into(), types.into()));
    parts.push(("_rels/.rels".into(), list(&main).into_bytes()));
    parts.push((
        "word/_rels/document.xml.rels".into(),
        list(&relations).into_bytes(),
    ));
    let text = filled(&format!(
        "<w:document NS><w:body>{body}</w:body></w:document>"
    ));
    parts.push(("word/document.xml".into(), text.into_bytes()));
    parts
}

fn run(text: &str) -> String {
    format!(r#"<w:r><w:t xml:space="preserve">{text}</w:t></w:r>"#)
}

fn para(text: &str) -> String {
    format!("<w:p>{}</w:p>", run(text))
}

fn styled(props: &str, text: &str) -> String {
    format!("<w:p><w:pPr>{props}</w:pPr>{}</w:p>", run(text))
}

/// Words that look random and are always the same.
fn words(count: usize, seed: u32) -> String {
    const WORDS: [&str; 12] = [
        "north",
        "a",
        "river",
        "stone,",
        "paper",
        "of",
        "considerable",
        "metal.",
        "in",
        "following",
        "ocean",
        "to",
    ];
    let mut random = seed.wrapping_mul(0x9e37_79b9) | 1;
    let mut out = Vec::new();
    for _ in 0..count {
        random ^= random << 13;
        random ^= random >> 17;
        random ^= random << 5;
        out.push(WORDS[random as usize % WORDS.len()]);
    }
    out.join(" ")
}

fn cell(props: &str, inner: &str) -> String {
    format!("<w:tc><w:tcPr>{props}</w:tcPr>{inner}</w:tc>")
}

fn row(props: &str, cells: &str) -> String {
    format!("<w:tr><w:trPr>{props}</w:trPr>{cells}</w:tr>")
}

fn table(props: &str, columns: &[usize], rows: &str) -> String {
    let grid: String = columns
        .iter()
        .map(|w| format!(r#"<w:gridCol w:w="{w}"/>"#))
        .collect();
    format!("<w:tbl><w:tblPr>{props}</w:tblPr><w:tblGrid>{grid}</w:tblGrid>{rows}</w:tbl>")
}

fn foot(id: usize) -> String {
    format!(
        r#"<w:r><w:rPr><w:vertAlign w:val="superscript"/></w:rPr><w:footnoteReference w:id="{id}"/></w:r>"#
    )
}

fn shape(kind: &str, w: usize, h: usize, props: &str, text: &str) -> String {
    let text = if text.is_empty() {
        String::new()
    } else {
        format!("<wps:txbx><w:txbxContent>{text}</w:txbxContent></wps:txbx>")
    };
    format!(
        r#"<a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><wps:wsp><wps:spPr><a:xfrm {props}><a:off x="0" y="0"/><a:ext cx="{}" cy="{}"/></a:xfrm><a:prstGeom prst="{kind}"/><a:solidFill><a:srgbClr val="DDEEFF"/></a:solidFill><a:ln w="12700"><a:solidFill><a:srgbClr val="FF0000"/></a:solidFill></a:ln></wps:spPr>{text}<wps:bodyPr anchor="ctr"/></wps:wsp></a:graphicData></a:graphic>"#,
        w * 12700,
        h * 12700
    )
}

fn picture(crop: &str) -> String {
    format!(
        r#"<a:graphic><a:graphicData uri="p"><pic:pic><pic:blipFill><a:blip r:embed="image"/>{crop}</pic:blipFill><pic:spPr/></pic:pic></a:graphicData></a:graphic>"#
    )
}

fn inline(w: usize, h: usize, graphic: &str) -> String {
    format!(
        r#"<w:r><w:drawing><wp:inline><wp:extent cx="{}" cy="{}"/>{graphic}</wp:inline></w:drawing></w:r>"#,
        w * 12700,
        h * 12700
    )
}

/// A drawing beside the text. `place` has the two positions.
fn floating(w: usize, h: usize, props: &str, place: &str, wrap: &str, graphic: &str) -> String {
    format!(
        r#"<w:r><w:drawing><wp:anchor distL="114300" distR="114300" distT="0" distB="0" {props}>{place}<wp:extent cx="{}" cy="{}"/>{wrap}{graphic}</wp:anchor></w:drawing></w:r>"#,
        w * 12700,
        h * 12700
    )
}

fn at(from_h: &str, h: &str, from_v: &str, v: &str) -> String {
    let place = |value: &str| match value.parse::<i64>() {
        Ok(points) => format!("<wp:posOffset>{}</wp:posOffset>", points * 12700),
        Err(_) => format!("<wp:align>{value}</wp:align>"),
    };
    format!(
        r#"<wp:positionH relativeFrom="{from_h}">{}</wp:positionH><wp:positionV relativeFrom="{from_v}">{}</wp:positionV>"#,
        place(h),
        place(v)
    )
}

const SQUARE: &str = r#"<wp:wrapSquare wrapText="bothSides"/>"#;

fn many(count: usize, seed: u32, length: usize) -> String {
    (0..count)
        .map(|i| para(&words(length + i % 7, seed + i as u32)))
        .collect()
}

fn text_documents() -> Vec<(&'static str, String)> {
    let borders = r#"<w:pBdr><w:top w:val="single" w:sz="12" w:space="2" w:color="FF0000"/><w:left w:val="double" w:sz="6" w:space="4" w:color="00AA00"/><w:bottom w:val="dotted" w:sz="8" w:space="3" w:color="0000FF"/><w:right w:val="dashed" w:sz="6" w:space="4" w:color="000000"/><w:between w:val="single" w:sz="4" w:space="1" w:color="888888"/></w:pBdr><w:shd w:val="clear" w:fill="FFFFCC"/>"#;
    let tabs = r#"<w:tabs><w:tab w:val="left" w:pos="1000"/><w:tab w:val="center" w:pos="4000" w:leader="dot"/><w:tab w:val="decimal" w:pos="6000"/><w:tab w:val="right" w:pos="9000" w:leader="underscore"/></w:tabs>"#;
    let tab = "<w:r><w:tab/></w:r>";
    let list = |level: usize, text: &str| {
        styled(
            &format!(r#"<w:numPr><w:ilvl w:val="{level}"/><w:numId w:val="1"/></w:numPr>"#),
            text,
        )
    };
    let changed = format!(
        r#"<w:p>{}<w:del w:id="1" w:author="a"><w:r><w:delText>deleted words</w:delText></w:r></w:del><w:ins w:id="2" w:author="a">{}</w:ins>{}</w:p><w:p><w:pPr><w:rPr><w:del w:id="3" w:author="a"/></w:rPr></w:pPr>{}</w:p>{}"#,
        run("Some text, "),
        run("inserted words"),
        run(" and the end."),
        run("A paragraph that joins"),
        para("the next one.")
    );
    vec![
        (
            "paragraphs",
            [
                styled(r#"<w:pStyle w:val="Head"/>"#, "A heading"),
                styled(r#"<w:jc w:val="both"/><w:ind w:firstLine="400"/>"#, &words(70, 5)),
                styled(r#"<w:jc w:val="center"/>"#, &words(30, 6)),
                styled(r#"<w:jc w:val="right"/><w:ind w:left="700" w:right="900"/>"#, &words(40, 7)),
                styled(r#"<w:spacing w:line="480" w:lineRule="auto"/><w:ind w:left="720" w:hanging="720"/>"#, &words(40, 8)),
                styled(r#"<w:spacing w:line="200" w:lineRule="exact" w:before="300"/>"#, &words(40, 9)),
                styled(r#"<w:spacing w:line="500" w:lineRule="atLeast"/>"#, &words(20, 10)),
                styled(r#"<w:spacing w:before="0" w:beforeAutospacing="1" w:after="0" w:afterAutospacing="1"/>"#, &words(20, 11)),
                format!(
                    r#"<w:p>{}<w:r><w:rPr><w:b/><w:i/><w:u w:val="single"/><w:color w:val="C00000"/><w:sz w:val="36"/></w:rPr><w:t>large</w:t></w:r><w:r><w:rPr><w:highlight w:val="yellow"/><w:strike/></w:rPr><w:t xml:space="preserve"> marked </w:t></w:r><w:r><w:rPr><w:vertAlign w:val="subscript"/></w:rPr><w:t>low</w:t></w:r><w:r><w:rPr><w:spacing w:val="40"/><w:shd w:val="clear" w:fill="000000"/></w:rPr><w:t>dark</w:t></w:r><w:r><w:br/><w:t>after a break</w:t></w:r><w:hyperlink w:anchor="x">{}</w:hyperlink></w:p>"#,
                    run("Look: "),
                    run(" a link")
                ),
                "<w:p/>".into(),
                styled(r#"<w:shd w:val="clear" w:fill="203040"/>"#, "White on dark"),
                styled("<w:bidi/>", "\u{202e}backwards\u{202c} forwards \u{202e}again\u{202c}"),
            ]
            .concat(),
        ),
        (
            "boxes",
            [
                styled(borders, &words(30, 12)),
                styled(borders, &words(10, 13)),
                styled(borders, "last of the box"),
                para("outside"),
                styled(&format!(r#"{borders}<w:ind w:left="600" w:right="500" w:hanging="300"/>"#), &words(400, 14)),
                styled(r#"<w:pStyle w:val="Tight"/>"#, "near"),
                styled(r#"<w:pStyle w:val="Tight"/>"#, "each other"),
                para("and not"),
            ]
            .concat(),
        ),
        (
            "tabs and lists",
            [
                format!(
                    "<w:p><w:pPr>{tabs}</w:pPr>{}{tab}{}{tab}{}{tab}{}{tab}{}</w:p>",
                    run("a"), run("left"), run("center"), run("12.75"), run("right")
                ),
                format!("<w:p>{}{tab}{}{tab}{tab}{}</w:p>", run("usual"), run("stops"), run("here")),
                list(0, "one"),
                list(1, &words(30, 15)),
                list(1, "two"),
                list(2, "deep"),
                list(0, "next"),
                styled(r#"<w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr><w:jc w:val="center"/>"#, "centered"),
            ]
            .concat(),
        ),
        ("changes", changed),
    ]
}

fn page_documents() -> Vec<(&'static str, String)> {
    let section = |inner: &str| format!("<w:sectPr>{inner}</w:sectPr>");
    let ends = |inner: &str, text: &str| styled(&section(inner), text);
    let bands = r#"<w:headerReference w:type="default" r:id="header"/><w:footerReference w:type="default" r:id="footer"/>"#;
    let kept: String = (0..6)
        .map(|i| styled("<w:keepNext/>", &format!("kept {i} {}", words(9, i))))
        .collect();
    let columns = r#"<w:type w:val="continuous"/><w:cols w:num="3" w:space="300" w:sep="1"/>"#;
    let one = r#"<w:type w:val="continuous"/>"#;
    vec![
        (
            "keeping lines",
            [
                many(9, 20, 60),
                kept.clone(),
                para(&words(60, 30)),
                many(8, 31, 45),
                styled("<w:keepLines/>", &words(150, 40)),
                many(5, 41, 90),
                styled(r#"<w:widowControl w:val="0"/>"#, &words(90, 50)),
                styled("<w:pageBreakBefore/>", "On a new page"),
                format!("<w:p>{}<w:r><w:br w:type=\"page\"/></w:r>{}</w:p>", run("before the break"), run("after it")),
                styled(r#"<w:pStyle w:val="Head"/>"#, "The end"),
                section(&format!("{bands}<w:pgNumType w:start=\"7\"/>")),
            ]
            .concat(),
        ),
        (
            "columns",
            [
                many(2, 60, 30),
                ends(one, "Now in columns:"),
                many(7, 62, 25),
                ends(columns, "last in columns"),
                many(1, 70, 30),
                ends(one, "again"),
                many(5, 71, 40),
                format!("<w:p>{}<w:r><w:br w:type=\"column\"/></w:r>{}</w:p>", run("before"), run("in the next column")),
                many(6, 72, 40),
                section(r#"<w:cols w:num="2" w:space="400" w:equalWidth="0"><w:col w:w="3000" w:space="500"/><w:col w:w="5500"/></w:cols>"#),
            ]
            .concat(),
        ),
        (
            "sections",
            [
                para("Centered on its page"),
                ends(&format!(r#"{bands}<w:pgSz w:w="8000" w:h="6000"/><w:pgMar w:top="900" w:right="800" w:bottom="900" w:left="700" w:header="300" w:footer="300"/><w:vAlign w:val="center"/><w:pgBorders w:offsetFrom="text"><w:top w:val="single" w:sz="8" w:space="4" w:color="112233"/><w:left w:val="single" w:sz="8" w:space="4" w:color="112233"/><w:bottom w:val="double" w:sz="4" w:space="4" w:color="112233"/><w:right w:val="single" w:sz="8" w:space="4" w:color="112233"/></w:pgBorders>"#), "with borders"),
                many(4, 80, 60),
                ends(r#"<w:type w:val="oddPage"/><w:pgNumType w:fmt="lowerRoman" w:start="4"/><w:titlePg/>"#, "odd"),
                many(2, 90, 60),
                ends(r#"<w:type w:val="evenPage"/><w:pgSz w:w="15840" w:h="12240" w:orient="landscape"/>"#, "even"),
                para("The last one"),
                section(r#"<w:pgBorders w:offsetFrom="page"><w:top w:val="dashed" w:sz="12" w:space="20" w:color="FF00FF"/></w:pgBorders>"#),
            ]
            .concat(),
        ),
        (
            "notes",
            [
                format!("<w:p>{}{}{}</w:p>", run(&words(30, 100)), foot(1), run(&words(20, 101))),
                many(6, 102, 50),
                format!("<w:p>{}{}{}{}</w:p>", run(&words(80, 110)), foot(2), run(&words(60, 111)), foot(1)),
                many(4, 112, 60),
                format!("<w:p>{}<w:r><w:endnoteReference w:id=\"1\"/></w:r>{}<w:r><w:endnoteReference w:id=\"2\"/></w:r></w:p>", run("Endnotes: "), run(" and ")),
                many(3, 120, 40),
            ]
            .concat(),
        ),
        (
            "a long note",
            [
                many(3, 130, 50),
                format!("<w:p>{}{}{}</w:p>", run(&words(12, 131)), foot(3), run(" after")),
                many(2, 132, 50),
            ]
            .concat(),
        ),
    ]
}

fn table_documents() -> Vec<(&'static str, String)> {
    // Without fixed widths, Rust splits the words of narrow columns into letters. Blood doesn't do that.
    let lines = r#"<w:tblStyle w:val="Lines"/><w:tblLayout w:type="fixed"/>"#;
    let plain = |text: &str| cell("", &para(text));
    let merged = [
        row("", &[
            cell(r#"<w:gridSpan w:val="2"/><w:shd w:val="clear" w:fill="FFDDDD"/>"#, &para("wide")),
            cell(r#"<w:vMerge w:val="restart"/><w:vAlign w:val="center"/>"#, &para("tall")),
        ].concat()),
        row(r#"<w:trHeight w:val="900"/>"#, &[
            cell(r#"<w:vAlign w:val="bottom"/>"#, &para("low")),
            cell(r#"<w:tcBorders><w:top w:val="single" w:sz="24" w:color="00FFFF"/><w:right w:val="nil"/></w:tcBorders>"#, &para(&words(12, 140))),
            cell("<w:vMerge/>", "<w:p/>"),
        ].concat()),
        row(r#"<w:trHeight w:val="300" w:hRule="exact"/>"#, &[plain(&words(20, 141)), plain("b"), plain("c")].concat()),
    ].concat();
    let long: String = (0..60)
        .map(|i| {
            let split = if i == 25 {
                words(140, 142)
            } else {
                words(3 + i % 9, 150 + i as u32)
            };
            let props = match i {
                0 => "<w:tblHeader/>",
                31 => "<w:cantSplit/>",
                _ => "",
            };
            row(
                props,
                &[plain(&format!("row {i}")), plain(&split), plain("x")].concat(),
            )
        })
        .collect();
    let inner = table(
        lines,
        &[1500, 1500],
        &row("", &[plain("in"), plain("side")].concat()),
    );
    let nested = row(
        "",
        &[
            plain("outer"),
            cell("", &format!("{}{inner}{}", para("before"), para("after"))),
        ]
        .concat(),
    );
    let tall = row(
        "",
        &[
            plain(&words(900, 200)),
            plain(&words(300, 201)),
            plain("short"),
        ]
        .concat(),
    );
    let noted = row(
        "",
        &cell("", &format!("<w:p>{}{}</w:p>", run("with a note"), foot(2))),
    );
    vec![
        (
            "tables",
            [
                table(lines, &[2000, 3000, 1500], &merged),
                para("between"),
                table(&format!(r#"{lines}<w:jc w:val="center"/>"#), &[1200, 4000], &nested),
                para("right to left"),
                table(&format!(r#"{lines}<w:bidiVisual/>"#), &[1200, 2000, 900], &row("", &[plain("1"), plain("2"), plain("3")].concat())),
                para("fitted to what is in it"),
                table(r#"<w:tblW w:w="0" w:type="auto"/>"#, &[], &row("", &[plain("short"), plain(&words(4, 143)), plain("of some length")].concat())),
                table(r#"<w:tblW w:w="2500" w:type="pct"/><w:tblInd w:w="800" w:type="dxa"/><w:tblLayout w:type="fixed"/>"#, &[3000, 3000], &row("", &[plain("half"), plain("as wide")].concat())),
                para("the end"),
            ]
            .concat(),
        ),
        ("long table", [para("A table:"), table(lines, &[1500, 5000, 1000], &long), para("after")].concat()),
        ("tall row", [para("A row:"), table(lines, &[4000, 3000, 1000], &tall), para("after")].concat()),
        (
            "table beside text",
            [
                table(&format!(r#"<w:tblpPr w:leftFromText="180" w:rightFromText="180" w:vertAnchor="text" w:horzAnchor="margin" w:tblpXSpec="right" w:tblpY="200"/>{lines}"#), &[1200, 1200], &[row("", &[plain("a"), plain("b")].concat()), row("", &[plain("c"), plain("d")].concat())].concat()),
                many(4, 210, 70),
                table(lines, &[5000], &noted),
                many(2, 220, 30),
            ]
            .concat(),
        ),
    ]
}

fn object_documents() -> Vec<(&'static str, String)> {
    let pic = picture("");
    let cut = picture(r#"<a:srcRect l="25000" t="10000" r="5000" b="0"/>"#);
    let boxed = [
        para("Text in a box"),
        styled(r#"<w:jc w:val="right"/>"#, "on the right"),
    ]
    .concat();
    let shapes: String = [
        "rect",
        "ellipse",
        "roundRect",
        "triangle",
        "rtTriangle",
        "diamond",
        "rightArrow",
        "leftArrow",
        "line",
        "star5",
    ]
    .iter()
    .map(|kind| inline(50, 36, &shape(kind, 50, 36, "", "")))
    .collect();
    let mix = [
        format!("<w:p>{}{}{}{}{}</w:p>", run("Pictures: "), inline(60, 40, &pic), run(" and "), inline(90, 30, &cut), run(&words(30, 230))),
        format!("<w:p>{shapes}</w:p>"),
        format!("<w:p>{}{}</w:p>", inline(150, 80, &shape("roundRect", 150, 80, "", &boxed)), inline(100, 60, &shape("rect", 100, 60, r#"rot="2700000" flipH="1""#, ""))),
        format!("<w:p>{}{}</w:p>", inline(80, 30, r#"<a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/chart"/></a:graphic>"#), run(" a chart")),
        "<w:p><w:r><w:pict><v:shape style=\"width:30pt;height:20pt\"><v:imagedata r:id=\"image\"/></v:shape></w:pict></w:r></w:p>".to_owned(),
    ].concat();
    let beside = |place: &str, wrap: &str, props: &str, seed: u32| {
        format!(
            "<w:p>{}{}</w:p>",
            floating(150, 90, props, place, wrap, &pic),
            run(&words(120, seed))
        )
    };
    vec![
        ("objects", mix),
        (
            "beside",
            [
                beside(&at("column", "right", "paragraph", "0"), SQUARE, "", 240),
                many(1, 241, 60),
                beside(&at("margin", "center", "paragraph", "20"), SQUARE, "", 242),
                many(1, 243, 60),
                beside(
                    &at("column", "0", "paragraph", "10"),
                    "<wp:wrapTopAndBottom/>",
                    "",
                    244,
                ),
                beside(
                    &at("page", "300", "page", "560"),
                    "<wp:wrapNone/>",
                    r#"behindDoc="1""#,
                    245,
                ),
                beside(
                    &at("rightMargin", "5", "margin", "bottom"),
                    "<wp:wrapNone/>",
                    "",
                    246,
                ),
                many(3, 247, 80),
            ]
            .concat(),
        ),
    ]
}

/// The documents of the comparison in `doc_files`, in another font.
fn read_documents() -> Vec<(String, Parts)> {
    let all: Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/interop/doc_files/documents.json"
    ))
    .expect("JSON");
    // Signs that are only in fonts of this computer. And what Blood does better: lines between columns aren't on the page
    // before them, and a picture without a size isn't there.
    let others = [
        ("\u{6f22}", "m"),
        ("\u{5b57}", "n"),
        ("\u{1f600}", "o"),
        ("m:oMath", "m:other"),
        ("<w:noBreakHyphen/>", ""),
        (
            "w:font=\"Wingdings\" w:char=\"F0FC\"",
            "w:font=\"Noto Sans\" w:char=\"41\"",
        ),
        ("w:sep=\"1\"", ""),
        ("cx=\"-5\" cy=\"x\"", "cx=\"254000\" cy=\"127000\""),
    ];
    let text = |v: &Value| {
        let mut out = with_one_font(v.as_str().expect("text"));
        for (from, to) in others {
            out = out.replace(from, to);
        }
        out.into_bytes()
    };
    let shared: Parts = all["parts"]
        .as_array()
        .expect("parts")
        .iter()
        .map(|p| (p[0].as_str().expect("a name").to_owned(), text(&p[1])))
        .collect();
    let documents = all["documents"].as_array().expect("documents");
    documents
        .iter()
        .map(|d| {
            let mut parts = shared.clone();
            parts.push(("word/document.xml".into(), text(&d["document"])));
            (
                format!("read {}", d["name"].as_str().expect("a name")),
                parts,
            )
        })
        .collect()
}

#[test]
fn documents() {
    let mut all = read_documents();
    for (name, body) in [
        text_documents(),
        page_documents(),
        table_documents(),
        object_documents(),
    ]
    .concat()
    {
        all.push((name.to_owned(), document(&body)));
    }
    let mut names = String::new();
    for (name, parts) in all {
        let file = zipped(&parts);
        // The places of all characters are a lot of text, so only some have them.
        let is_every = name == "paragraphs" || name == "tabs and lists";
        let name = name.replace(' ', "-");
        expect(AREA, &format!("{name}.docx"), &file);
        expect(AREA, &format!("{name}.txt"), dump(&file, false, is_every));
        if name == "changes" || name == "read-text" {
            let shown = dump(&file, true, is_every);
            expect(AREA, &format!("{name}.shown.txt"), shown);
        }
        names.push_str(&name);
        names.push('\n');
    }
    expect(AREA, "names.txt", names);
}
