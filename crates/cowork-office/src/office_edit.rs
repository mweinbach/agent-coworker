//! Native, revision-scoped DOCX and PPTX edits. Only the requested XML ranges
//! change. Unrelated parts, including media and relationships, stay compressed.
use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Write};
use std::ops::Range;

pub use cowork_protocol::office::{
    OfficeBlock, OfficeChange, OfficeContent, OfficeRange, OfficeRect,
};
use roxmltree::{Document, Node, ParsingOptions};
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

use super::pptx::{MAX_PPTX_SLIDES, read_ordered_slide_parts};
use super::zip_guard::{
    BoundedZipArchive, MAX_OOXML_TEXT_CHARS, open_bounded_zip, read_relationships, read_zip_text,
    resolve_relationship_target,
};

mod paragraph;
#[cfg(test)]
mod tests;

const PRESENTATION: &str = "ppt/presentation.xml";
const MAX_BLOCKS: usize = 50_000;
const MAX_RANGES: usize = 100_000;
type Edit = (Range<usize>, String);

fn xml_doc(source: &str) -> Result<Document<'_>, String> {
    Document::parse_with_options(
        source,
        ParsingOptions {
            nodes_limit: 400_000,
            ..Default::default()
        },
    )
    .map_err(|e| format!("Cannot parse Office XML: {e}"))
}

fn tag<'a>(n: Node<'_, 'a>) -> &'a str {
    n.tag_name().name()
}

fn child<'a, 's>(node: Node<'a, 's>, local: &str) -> Option<Node<'a, 's>> {
    node.children().find(|n| tag(*n) == local)
}

fn source<'s>(n: Node<'_, 's>) -> &'s str {
    &n.document().input_text()[n.range()]
}

fn apply_edits(xml: &str, edits: Vec<Edit>) -> Result<String, String> {
    let mut output = String::with_capacity(xml.len());
    let mut start = 0;
    for (range, value) in edits {
        let Some(before) = xml.get(start..range.start) else {
            return Err("Overlapping Office edits.".into());
        };
        if output.len() + before.len() + value.len() > MAX_OOXML_TEXT_CHARS {
            return Err("Updated Office part is too large.".into());
        }
        output.push_str(before);
        output.push_str(&value);
        start = range.end;
    }
    output.push_str(&xml[start..]);
    // Re-check both syntax and bounds before handing data to the file writer.
    if output.len() > MAX_OOXML_TEXT_CHARS {
        return Err("Updated Office part is too large.".into());
    }
    xml_doc(&output)?;
    Ok(output)
}

pub fn read_office(bytes: &[u8], kind: &str) -> Result<OfficeContent, String> {
    Ok(process(bytes, kind, &[], None)?.content)
}

pub fn edit_office(
    bytes: &[u8],
    kind: &str,
    changes: &[OfficeChange],
    slide_order: Option<&[usize]>,
) -> Result<Vec<u8>, String> {
    let session = process(bytes, kind, changes, slide_order)?;
    if session.replacements.is_empty() {
        return Ok(bytes.to_vec());
    }
    rewrite_archive(bytes, session.replacements)
        .map_err(|e| format!("Cannot write Office file: {e}"))
}

fn rewrite_archive(
    bytes: &[u8],
    mut replacements: HashMap<String, String>,
) -> Result<Vec<u8>, String> {
    let mut archive = ZipArchive::new(Cursor::new(bytes)).map_err(|e| e.to_string())?;
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    writer
        .set_raw_comment(archive.comment().into())
        .map_err(|e| e.to_string())?;
    for i in 0..archive.len() {
        let entry = archive.by_index_raw(i).map_err(|e| e.to_string())?;
        let name = entry.name().map_err(|e| e.to_string())?;
        if let Some(xml) = replacements.remove(name.as_ref()) {
            let opts =
                SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
            writer
                .start_file(name.as_ref(), opts)
                .map_err(|e| e.to_string())?;
            writer
                .write_all(xml.as_bytes())
                .map_err(|e| e.to_string())?;
        } else {
            writer.raw_copy_file(entry).map_err(|e| e.to_string())?;
        }
    }
    if !replacements.is_empty() {
        return Err("An edited Office part is missing.".into());
    }
    let result = writer.finish().map_err(|e| e.to_string())?.into_inner();
    open_bounded_zip(&result)?;
    Ok(result)
}

#[derive(Default)]
struct Session<'a> {
    content: OfficeContent,
    pending: HashMap<&'a str, &'a OfficeChange>,
    replacements: HashMap<String, String>,
    text_bytes: usize,
    range_count: usize,
}

fn process<'a>(
    bytes: &[u8],
    kind: &str,
    changes: &'a [OfficeChange],
    slide_order: Option<&[usize]>,
) -> Result<Session<'a>, String> {
    let mut archive = open_bounded_zip(bytes)?;
    let mut seen = HashSet::new();
    for part in archive.part_names() {
        if !seen.insert(part.as_str()) {
            return Err("The Office file contains duplicate package parts.".into());
        }
        if (!changes.is_empty() || slide_order.is_some()) && part.starts_with("_xmlsignatures/") {
            return Err("Editing a digitally signed file would invalidate its signature.".into());
        }
    }

    let mut session = Session::default();
    let mut bytes_in = 0;
    let mut range_count = 0;
    for change in changes {
        bytes_in += change.text.as_ref().map_or(0, String::len);
        range_count += change.ranges.len();
        if bytes_in > MAX_OOXML_TEXT_CHARS || range_count > MAX_RANGES || changes.len() > MAX_BLOCKS
        {
            return Err("Too many Office changes in one save.".into());
        }
        if session.pending.insert(&change.id, change).is_some() {
            return Err("A block can only be changed once in a save.".into());
        }
    }
    session.content.kind = kind.to_owned();
    match kind {
        "word" if slide_order.is_none() => {
            session.content.page_count = 1;
            session.read_part(&mut archive, "word/document.xml", Part::Word)?;
        }
        "word" => return Err("Only PowerPoint decks have a slide order.".into()),
        "slides" => session.presentation(&mut archive, slide_order)?,
        _ => return Err("Office editing supports DOCX and PPTX files.".into()),
    }
    if !session.pending.is_empty() {
        return Err("The requested text block is unavailable. Reopen the file.".into());
    }
    Ok(session)
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Part {
    Word,
    Slide {
        page: usize,
        size: Option<(f64, f64)>,
    },
    Notes(usize),
}

impl Session<'_> {
    fn presentation(
        &mut self,
        archive: &mut BoundedZipArchive<'_>,
        order: Option<&[usize]>,
    ) -> Result<(), String> {
        let slides = read_ordered_slide_parts(archive)?;
        let count = slides.len();
        if count == 0 || count > MAX_PPTX_SLIDES {
            return Err("The PowerPoint file has an invalid slide count.".into());
        }
        self.content.page_count = count;
        let mut size = None;
        if archive.contains_part(PRESENTATION) {
            let xml = read_zip_text(archive, PRESENTATION)?;
            let doc = xml_doc(&xml)?;
            let root = doc.root_element();
            size = child(root, "sldSz").and_then(|area| pair(area, "cx", "cy"));
            if let Some(order) = order {
                let mut sorted = order.to_vec();
                sorted.sort_unstable();
                if sorted.into_iter().ne(0..count) {
                    return Err("Slide order must contain every slide exactly once.".into());
                }
                let list = child(root, "sldIdLst").ok_or("The slide order cannot be edited.")?;
                let ids: Vec<_> = list.children().filter(|n| tag(*n) == "sldId").collect();
                if ids.len() != count {
                    return Err("Slide relationships are incomplete.".into());
                }
                let edits: Vec<_> = order
                    .iter()
                    .enumerate()
                    .filter(|(i, from)| *i != **from)
                    .map(|(i, &from)| (ids[i].range(), source(ids[from]).to_owned()))
                    .collect();
                if !edits.is_empty() {
                    self.replacements
                        .insert(PRESENTATION.to_owned(), apply_edits(&xml, edits)?);
                }
            }
        } else if order.is_some() {
            return Err("This deck has no editable slide list.".into());
        }
        let mut visited = HashSet::new();
        for (page, slide) in slides.into_iter().enumerate() {
            if !slide.part.starts_with("ppt/slides/") || !visited.insert(slide.part.clone()) {
                return Err("Unexpected or duplicate PowerPoint slide relationship.".into());
            }
            self.read_part(archive, &slide.part, Part::Slide { page, size })?;
            let rels = read_relationships(archive, &slide.part)?;
            if let Some(rel) = rels.values().find(|r| r.rel_type.ends_with("/notesSlide")) {
                let notes = resolve_relationship_target(&slide.part, &rel.target);
                if notes.starts_with("ppt/notesSlides/")
                    && archive.contains_part(&notes)
                    && visited.insert(notes.clone())
                {
                    self.read_part(archive, &notes, Part::Notes(page))?;
                }
            }
        }
        Ok(())
    }

    fn read_part(
        &mut self,
        archive: &mut BoundedZipArchive<'_>,
        path: &str,
        part: Part,
    ) -> Result<(), String> {
        let xml = read_zip_text(archive, path)?;
        let doc = xml_doc(&xml)?;
        // New Word files may contain only section properties. Expose the
        // initial insertion point without touching the file until a save.
        let blank;
        let doc = if part == Part::Word
            && !doc.descendants().any(|n| {
                tag(n) == "p"
                    && n.tag_name().namespace() == doc.root_element().tag_name().namespace()
            }) {
            let body = child(doc.root_element(), "body").ok_or("Missing Word document body.")?;
            blank = paragraph::with_blank_paragraph(body);
            xml_doc(&blank)?
        } else if let Part::Slide { size, .. } = part
            && let Some(prepared) = with_blank_slide(doc.root_element(), size)?
        {
            blank = prepared;
            xml_doc(&blank)?
        } else {
            doc
        };
        let xml = doc.input_text();
        let root = doc.root_element();
        let (expected, page, prefix) = match part {
            Part::Word => ("document", 0, "w"),
            Part::Slide { page, .. } => ("sld", page, "s"),
            Part::Notes(page) => ("notes", page, "n"),
        };
        if tag(root) != expected {
            return Err(format!("Invalid Office part: {path}"));
        }
        let mut patches = vec![];
        let mut patched_bytes = 0;
        let mut table_cells = HashMap::new();
        let mut table_num = 0;
        let mut index = 0;
        let mut shapes = HashMap::new();
        let word = part == Part::Word;
        for node in root.descendants().filter(Node::is_element) {
            if tag(node) == "tbl" {
                table_num += 1;
                for (row_index, row) in node.children().filter(|n| tag(*n) == "tr").enumerate() {
                    for (col_index, cell) in row.children().filter(|n| tag(*n) == "tc").enumerate()
                    {
                        table_cells.insert(cell.id(), (table_num, row_index + 1, col_index + 1));
                    }
                }
                continue;
            }
            if tag(node) != "p"
                || (word && node.tag_name().namespace() != root.tag_name().namespace())
            {
                continue;
            }
            let id = format!("{prefix}{page}-{index}");
            index += 1;
            if !word && !node.parent_element().is_some_and(|p| tag(p) == "txBody") {
                continue;
            }
            if node.ancestors().skip(1).any(|n| {
                matches!(
                    tag(n),
                    "p" | "del" | "moveFrom" | "AlternateContent" | "sdt"
                )
            }) {
                continue;
            }
            let cell = node.ancestors().find_map(|n| table_cells.get(&n.id()));
            let shape = node.ancestors().find(|n| tag(*n) == "sp");
            let meta = shape.map(|n| shapes.entry(n.id()).or_insert_with(|| Shape::new(n, part)));
            if matches!(part, Part::Notes(_)) && !meta.as_ref().is_some_and(|s| s.notes_body) {
                continue;
            }
            let Some(block) = paragraph::Paragraph::parse(node, word) else {
                continue;
            };
            if let Some(change) = self.pending.remove(id.as_str()) {
                let replacement = block.rewrite(change)?;
                if replacement != source(node) {
                    patched_bytes += replacement.len();
                    if patched_bytes > MAX_OOXML_TEXT_CHARS {
                        return Err("Edited Office part too large.".into());
                    }
                    patches.push((node.range(), replacement));
                }
            }
            let label = if let Some((t, r, c)) = cell {
                format!("Table {t} · Cell {r},{c}")
            } else if matches!(part, Part::Notes(_)) {
                "Notes".to_owned()
            } else if let Some(name) = meta.as_ref().and_then(|m| m.name.as_ref()) {
                name.clone()
            } else if word {
                format!("Paragraph {index}")
            } else {
                format!("Text {index}")
            };
            let output = block.describe(id, page, label, meta.and_then(|m| m.rect));
            self.text_bytes += output.text.len() + output.label.len();
            self.range_count += output.ranges.len();
            if self.content.blocks.len() >= MAX_BLOCKS
                || self.text_bytes > MAX_OOXML_TEXT_CHARS
                || self.range_count > MAX_RANGES
            {
                return Err("Document exceeds the editable text limit.".into());
            }
            self.content.blocks.push(output);
        }
        if !patches.is_empty() {
            self.replacements
                .insert(path.to_owned(), apply_edits(xml, patches)?);
        }
        Ok(())
    }
}

struct Shape {
    name: Option<String>,
    notes_body: bool,
    rect: Option<OfficeRect>,
}

impl Shape {
    fn new(shape: Node<'_, '_>, part: Part) -> Self {
        let nv = child(shape, "nvSpPr");
        let placeholder = nv
            .and_then(|n| child(n, "nvPr"))
            .and_then(|n| child(n, "ph"))
            .and_then(|n| n.attribute("type"));
        let name = match placeholder {
            Some("title" | "ctrTitle") => Some("Title".into()),
            Some("subTitle") => Some("Subtitle".into()),
            _ => nv
                .and_then(|n| child(n, "cNvPr"))
                .and_then(|n| n.attribute("name"))
                .filter(|s| !s.trim().is_empty())
                .map(|s| s.chars().take(128).collect()),
        };
        let rect = match part {
            Part::Slide {
                size: Some(size), ..
            } if !shape.ancestors().any(|n| tag(n) == "grpSp") => shape_rect(shape, size),
            _ => None,
        };
        Self {
            name,
            notes_body: placeholder == Some("body"),
            rect,
        }
    }
}

fn pair(node: Node<'_, '_>, x: &str, y: &str) -> Option<(f64, f64)> {
    Some((
        node.attribute(x)?.parse().ok()?,
        node.attribute(y)?.parse().ok()?,
    ))
}

fn shape_rect(shape: Node<'_, '_>, (width, height): (f64, f64)) -> Option<OfficeRect> {
    let xf = child(child(shape, "spPr")?, "xfrm")?;
    let (x, y) = pair(child(xf, "off")?, "x", "y")?;
    let (w, h) = pair(child(xf, "ext")?, "cx", "cy")?;
    if ![x, y, w, h, width, height].iter().all(|v| v.is_finite())
        || w <= 0.
        || h <= 0.
        || width <= 0.
        || height <= 0.
    {
        return None;
    }
    let left = (x / width).clamp(0., 1.);
    let top = (y / height).clamp(0., 1.);
    let right = ((x + w) / width).clamp(0., 1.);
    let bottom = ((y + h) / height).clamp(0., 1.);
    (right > left && bottom > top).then_some(OfficeRect {
        x: left,
        y: top,
        width: right - left,
        height: bottom - top,
    })
}

/// A slide with only pictures (or no shapes) needs an insertion point. Use
/// an existing empty title placeholder if available. Otherwise insert a
/// presentation-native text box only if the user actually edits the block.
fn with_blank_slide(
    root: Node<'_, '_>,
    size: Option<(f64, f64)>,
) -> Result<Option<String>, String> {
    let Some(tree) = child(root, "cSld").and_then(|n| child(n, "spTree")) else {
        return Ok(None);
    };
    if tree.descendants().any(|n| {
        tag(n) == "p"
            && n.parent_element().is_some_and(|p| tag(p) == "txBody")
            && child(n, "fld").is_none()
    }) {
        return Ok(None);
    }
    let (pres, draw) = if root
        .tag_name()
        .namespace()
        .is_some_and(|ns| ns.starts_with("http://purl.oclc.org/"))
    {
        (
            "http://purl.oclc.org/ooxml/presentationml/main",
            "http://purl.oclc.org/ooxml/drawingml/main",
        )
    } else {
        (
            "http://schemas.openxmlformats.org/presentationml/2006/main",
            "http://schemas.openxmlformats.org/drawingml/2006/main",
        )
    };
    let ns = format!(r#"xmlns:p="{pres}" xmlns:a="{draw}""#);
    if let Some(placeholder) = tree.children().find(|&n| {
        tag(n) == "sp"
            && child(n, "txBody").is_none()
            && child(n, "nvSpPr")
                .and_then(|n| child(n, "nvPr"))
                .and_then(|n| child(n, "ph"))
                .is_some_and(|n| {
                    matches!(
                        n.attribute("type"),
                        Some("title" | "ctrTitle" | "subTitle" | "body")
                    )
                })
    }) {
        let text = format!(r#"<p:txBody {ns}><a:bodyPr/><a:lstStyle/><a:p/></p:txBody>"#);
        return Ok(Some(paragraph::insert_before_tail(
            placeholder,
            "extLst",
            &text,
        )));
    }
    let id = tree
        .descendants()
        .filter(|n| tag(*n) == "cNvPr")
        .filter_map(|n| n.attribute("id")?.parse::<u32>().ok())
        .max()
        .unwrap_or(1)
        .checked_add(1)
        .ok_or("No available PowerPoint shape ID.")?;
    let (width, height) = size
        .filter(|(w, h)| *w > 0. && *h > 0. && w.is_finite() && h.is_finite())
        .unwrap_or((9_144_000., 6_858_000.));
    let (x, y, w, h) = (
        (width * 0.08) as i64,
        (height * 0.12) as i64,
        (width * 0.84) as i64,
        (height * 0.25) as i64,
    );
    let shape = format!(
        r#"<p:sp {ns}><p:nvSpPr><p:cNvPr id="{id}" name="Text box"/><p:cNvSpPr txBox="1"/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="{x}" y="{y}"/><a:ext cx="{w}" cy="{h}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom><a:noFill/></p:spPr><p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:pPr><a:defRPr sz="2800"/></a:pPr></a:p></p:txBody></p:sp>"#
    );
    Ok(Some(paragraph::insert_before_tail(tree, "extLst", &shape)))
}
