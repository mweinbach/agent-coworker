//! Formatted content of other programs: puts it in a document, and reads it from one.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use crate::docs::content::{self, CellAlign, ContentReader, Para, Piece, PieceKind, ShapeKind};
use crate::docs::document::Docx;
use crate::docs::package::image_size;
use crate::docs::props::{Border, HIGHLIGHTS, Justify, RunProps, VertAlign};
use crate::docs::styles::StyleKind;
use crate::docs::xml::{NodeId, escape};
use crate::html::{
    self, Block, Cell, Inline, Kind, ListMark, Look, Paragraph, Rich, Table, VerticalAlign,
};
use crate::render::Color;

use super::blocks::{MAX_CELLS, natural_widths};
use super::format::{self, PARA, RUN};
use super::spec::{Align, CellSpec, Run, TextFormat, plain};
use super::styles::Numbers;
use super::{At, Copied, Editor};

const MAX_COLUMNS: usize = 63;
/// A numbered list is a definition in the file. Past this many, lists count on from each other.
const MAX_LISTS: usize = 1_000;
/// The space between the text of a cell and its sides.
const CELL_SIDES: f32 = 10.8;

/// The lists of a paste, and how far they have counted.
#[derive(Default)]
struct Lists {
    /// Whether headings and code keep the look they came with, and not take the one of the style.
    keeps_look: bool,
    ids: HashMap<(usize, bool), i64>,
    /// The number each list has reached at each level.
    counts: HashMap<usize, [Option<i64>; 9]>,
    /// The number Word gives next at each level. All these lists share a definition, so they share
    /// this too.
    next: [i64; 9],
    made: usize,
    /// The list of all bullets, and the newest numbered one.
    bullets: Option<i64>,
    newest: Option<i64>,
}

/// A cell in its row, by grid column. One that a cell above covers has no content.
struct Placed<'a> {
    start: usize,
    end: usize,
    cell: Option<&'a Cell>,
}

fn hex([r, g, b]: [u8; 3]) -> String {
    format!("{r:02X}{g:02X}{b:02X}")
}

fn side(align: html::Align, right_to_left: bool) -> Align {
    // Word's left and right are the start and the end of the line.
    match align {
        html::Align::Left if right_to_left => Align::Right,
        html::Align::Right if right_to_left => Align::Left,
        html::Align::Left => Align::Left,
        html::Align::Right => Align::Right,
        html::Align::Center => Align::Center,
        html::Align::Justify => Align::Justify,
    }
}

/// Whether a paragraph is only text, which can join other text.
fn is_plain(block: &Block) -> bool {
    let Block::Paragraph(p) = block else {
        return false;
    };
    *p == Paragraph {
        inlines: p.inlines.clone(),
        ..Paragraph::default()
    }
}

impl Editor {
    /// Puts formatted content of another program at a place in the text, with the styles, lists,
    /// and tables of this document. Returns the place after it.
    pub fn paste_rich(
        &mut self,
        at: &At,
        offset: usize,
        rich: &Rich,
    ) -> Result<(At, usize), String> {
        let nodes = self.rich_nodes(at, rich, false)?;
        if nodes.is_empty() {
            return Err("There is nothing to paste.".into());
        }
        let joins = matches!(&rich.blocks[..], [block] if is_plain(block));
        if joins {
            self.lend_look(at, offset, nodes[0])?;
        }
        self.put_nodes(at, offset, &nodes, (!joins, !joins))
    }

    /// Puts all there is in another file in place of an empty paragraph, looking as it did there.
    pub fn fill_with(&mut self, at: &At, rich: &Rich) -> Result<(), String> {
        let nodes = self.rich_nodes(at, rich, true)?;
        self.put_nodes(at, 0, &nodes, (true, true)).map(drop)
    }

    fn rich_nodes(
        &mut self,
        at: &At,
        rich: &Rich,
        keeps_look: bool,
    ) -> Result<Vec<NodeId>, String> {
        let room = self.room(at);
        let track = std::mem::replace(&mut self.track, false);
        let mut lists = Lists {
            keeps_look,
            next: [1; 9],
            ..Lists::default()
        };
        let nodes = self.rich_blocks(&at.part, room, &rich.blocks, &mut lists);
        self.track = track;
        let nodes = nodes?;
        self.docx.refresh_formats();
        Ok(nodes)
    }

    /// Gives new text that joins a paragraph the font, size, and color of the text before it where
    /// it has none of its own.
    fn lend_look(&mut self, at: &At, offset: usize, new: NodeId) -> Result<(), String> {
        let para = self.para(at);
        let solid = |p: &&Piece| p.start < p.end && matches!(p.kind, PieceKind::Text);
        let mut before = para.pieces.iter().filter(solid);
        let base = before.rfind(|p| p.end <= offset || p.start < offset);
        let base = base
            .or_else(|| para.pieces.iter().find(solid))
            .map(|p| p.run);
        let xml = self.docx.xml_mut(&at.part);
        let base = match base {
            Some(run) => xml.child(run, "rPr"),
            None => xml.path(at.node, &["pPr", "rPr"]),
        };
        let Some(base) = base else {
            return Ok(());
        };
        for run in xml.descendants(new) {
            if !xml.is(run, "r") {
                continue;
            }
            let in_link = xml.ancestors(run).any(|a| xml.is(a, "hyperlink"));
            let props = xml.ensure_first(run, "rPr")?;
            for tag in ["rFonts", "sz", "szCs", "color"] {
                if xml.child(props, tag).is_some() || in_link && tag == "color" {
                    continue;
                }
                if let Some(own) = xml.child(base, tag) {
                    let copy = xml.clone_subtree(own)?;
                    xml.put(props, copy, RUN);
                }
            }
        }
        Ok(())
    }

    fn rich_blocks(
        &mut self,
        part: &str,
        room: f32,
        blocks: &[Block],
        lists: &mut Lists,
    ) -> Result<Vec<NodeId>, String> {
        let mut out = Vec::with_capacity(blocks.len());
        let names = self.bookmark_names();
        let mut after_table = false;
        for block in blocks {
            let is_table = matches!(block, Block::Table(_));
            if after_table && is_table {
                // Word makes one table of two that touch.
                out.push(self.docx.xml_mut(part).fragment("<w:p/>")?);
            }
            let node = match block {
                Block::Paragraph(p) => Some(self.rich_paragraph(part, room, p, &names, lists)?),
                Block::Table(table) => self.rich_table(part, room, table, lists)?,
                Block::Rule => Some(self.docx.xml_mut(part).fragment(super::blocks::DIVIDER)?),
            };
            after_table = is_table && node.is_some();
            out.extend(node);
        }
        Ok(out)
    }

    fn rich_paragraph(
        &mut self,
        part: &str,
        room: f32,
        p: &Paragraph,
        names: &HashSet<String>,
        lists: &mut Lists,
    ) -> Result<NodeId, String> {
        let node = self.docx.xml_mut(part).fragment("<w:p/>")?;
        let style = match p.kind {
            Kind::Body => None,
            Kind::Title => Some("Title".to_owned()),
            Kind::Subtitle => Some("Subtitle".to_owned()),
            Kind::Heading(level) => Some(format!("Heading {}", level.clamp(1, 6))),
            Kind::Quote => Some("Quote".to_owned()),
            Kind::Code => Some("Code".to_owned()),
        };
        if let Some(style) = style {
            self.set_style(part, node, &style)?;
        }
        if let Some(mark) = p.list {
            self.rich_item(part, node, mark, lists)?;
        }
        let xml = self.docx.xml_mut(part);
        if p.page_break || p.right_to_left || p.align.is_some() {
            let props = xml.ensure_first(node, "pPr")?;
            if p.page_break {
                format::put(xml, props, "<w:pageBreakBefore/>", PARA)?;
            }
            if p.right_to_left {
                format::put(xml, props, "<w:bidi/>", PARA)?;
            }
            if let Some(align) = p.align {
                format::align(xml, props, side(align, p.right_to_left), PARA)?;
            }
        }
        for inline in &p.inlines {
            let new = match inline {
                Inline::Text(span) if span.text.is_empty() => None,
                Inline::Text(span) => {
                    let mut format = text_format(
                        &span.look,
                        if lists.keeps_look { Kind::Body } else { p.kind },
                    );
                    format.link = self.usable_link(span.link.as_deref(), names);
                    let run = Run {
                        text: span.text.clone(),
                        format,
                    };
                    let new = self.new_run(part, None, false, &run)?;
                    if let Some(color) = span.look.highlight {
                        self.highlight(part, new, color)?;
                    }
                    Some(new)
                }
                Inline::Picture(picture) => self.rich_picture(part, room, picture, names)?,
            };
            if let Some(new) = new {
                self.docx.xml_mut(part).append(node, new);
            }
        }
        Ok(node)
    }

    /// A link that Word can have, and that goes somewhere.
    fn usable_link(&self, link: Option<&str>, names: &HashSet<String>) -> Option<String> {
        let link = link?.trim();
        let works = match link.strip_prefix('#') {
            Some(name) => names.contains(&name.to_lowercase()),
            None => link.split_once(':').is_some_and(|(scheme, _)| {
                ["http", "https", "mailto", "tel"]
                    .iter()
                    .any(|known| scheme.eq_ignore_ascii_case(known))
            }),
        };
        works.then(|| link.to_owned())
    }

    /// Colors the background of new text: with a highlighter when it has the color, or by shading.
    fn highlight(&mut self, part: &str, new: NodeId, color: [u8; 3]) -> Result<(), String> {
        let [r, g, b] = color;
        let named = HIGHLIGHTS.iter().find(|h| h.1 == Color::rgb(r, g, b));
        let xml = self.docx.xml_mut(part);
        for run in xml.descendants(new) {
            if !xml.is(run, "r") {
                continue;
            }
            let props = xml.ensure_first(run, "rPr")?;
            match named {
                Some((name, _)) => {
                    format::put(
                        xml,
                        props,
                        &format!(r#"<w:highlight w:val="{name}"/>"#),
                        RUN,
                    )?;
                }
                None => format::shade(xml, props, &hex(color), RUN)?,
            }
        }
        Ok(())
    }

    fn rich_picture(
        &mut self,
        part: &str,
        room: f32,
        picture: &html::Picture,
        names: &HashSet<String>,
    ) -> Result<Option<NodeId>, String> {
        let size = image_size(&picture.bytes).filter(|s| s.0 > 0 && s.1 > 0);
        let Some((width, height)) = size else {
            return Ok(None);
        };
        let (natural, ratio) = (width as f32 * 0.75, height as f32 / width as f32);
        let (width, height) = match (picture.width, picture.height) {
            (Some(w), Some(h)) => (w, h),
            (Some(w), None) => (w, w * ratio),
            (None, Some(h)) => (h / ratio, h),
            (None, None) => (natural, natural * ratio),
        };
        if !(width > 0.0 && height > 0.0 && width.is_finite() && height.is_finite()) {
            return Ok(None);
        }
        let scale = (room / width).min(620.0 / height).min(1.0);
        let size = (
            Some((width * scale).max(1.0)),
            Some((height * scale).max(1.0)),
        );
        let run = self.picture_run(part, room, (&picture.bytes, "Picture"), size, &picture.alt)?;
        let Some(link) = self.usable_link(picture.link.as_deref(), names) else {
            return Ok(Some(run));
        };
        let link = self.link_element(part, &link)?;
        self.docx.xml_mut(part).append(link, run);
        Ok(Some(link))
    }

    /// Puts a paragraph in the list it was in.
    fn rich_item(
        &mut self,
        part: &str,
        para: NodeId,
        mark: ListMark,
        lists: &mut Lists,
    ) -> Result<(), String> {
        let level = usize::from(mark.level).min(8);
        let key = (mark.list, mark.ordered);
        if mark.continues {
            return match lists.ids.get(&key) {
                Some(_) => {
                    let left = 540 + 360 * level;
                    let xml = self.docx.xml_mut(part);
                    let props = xml.ensure_first(para, "pPr")?;
                    format::put(xml, props, &format!(r#"<w:ind w:left="{left}"/>"#), PARA)
                }
                None => Ok(()),
            };
        }
        let counts = lists.counts.entry(mark.list).or_default();
        let number = mark
            .start
            .unwrap_or_else(|| counts[level].map_or(1, |n| n.saturating_add(1)))
            .clamp(0, 32_767);
        counts[level] = Some(number);
        counts[level + 1..].fill(None);
        let counts = *counts;
        let known = lists.ids.get(&key).copied();
        let id = match (known, lists.bullets, lists.newest) {
            (_, Some(bullets), _) if !mark.ordered => bullets,
            _ if !mark.ordered => {
                let id = self.add_list(Numbers::Bullets)?;
                *lists.bullets.insert(id)
            }
            (Some(id), ..) if lists.next[level] == number => id,
            (_, _, Some(id)) if lists.made >= MAX_LISTS => id,
            _ => {
                let above = |l: usize| counts[l].map_or(1, |n| (n + 1).min(32_767));
                let starts: Vec<i64> = (0..level).map(above).chain([number]).collect();
                lists.next[..=level].copy_from_slice(&starts);
                lists.made += 1;
                let id = self.add_list_from(&starts)?;
                *lists.newest.insert(id)
            }
        };
        if mark.ordered {
            lists.next[level] = number + 1;
            lists.next[level + 1..].fill(1);
        }
        lists.ids.insert(key, id);
        let style = match self.docx.xml(part).path(para, &["pPr", "pStyle"]) {
            Some(_) => None,
            None => Some(self.style_id("List Paragraph", StyleKind::Paragraph)?),
        };
        let xml = self.docx.xml_mut(part);
        let props = xml.ensure_first(para, "pPr")?;
        if let Some(style) = style {
            let style = format!(r#"<w:pStyle w:val="{}"/>"#, escape(&style));
            format::put(xml, props, &style, PARA)?;
        }
        let number =
            format!(r#"<w:numPr><w:ilvl w:val="{level}"/><w:numId w:val="{id}"/></w:numPr>"#);
        format::put(xml, props, &number, PARA)
    }

    /// A table, or nothing for one without cells.
    fn rich_table(
        &mut self,
        part: &str,
        room: f32,
        table: &Table,
        lists: &mut Lists,
    ) -> Result<Option<NodeId>, String> {
        let (rows, columns) = placed(table);
        if columns == 0 {
            return Ok(None);
        }
        if columns > MAX_COLUMNS || rows.len() * columns > MAX_CELLS {
            return Err(format!(
                "What you copied has a table of {} rows and {columns} columns. A table here can have at most {MAX_COLUMNS} columns and {MAX_CELLS} cells.",
                rows.len()
            ));
        }
        let grid = grid(table, &rows, columns, room);
        let style = match table.has_borders {
            true => format!(
                r#"<w:tblStyle w:val="{}"/>"#,
                escape(&self.style_id("Table Grid", StyleKind::Table)?)
            ),
            false => String::new(),
        };
        let columns_xml: String = grid
            .iter()
            .map(|w| format!(r#"<w:gridCol w:w="{w}"/>"#))
            .collect();
        let first = u8::from(table.header_rows > 0);
        let node = self.docx.xml_mut(part).fragment(&format!(
            r#"<w:tbl><w:tblPr>{style}<w:tblW w:w="{}" w:type="dxa"/><w:tblLayout w:type="fixed"/><w:tblLook w:val="{}" w:firstRow="{first}" w:lastRow="0" w:firstColumn="0" w:lastColumn="0" w:noHBand="0" w:noVBand="1"/></w:tblPr><w:tblGrid>{columns_xml}</w:tblGrid></w:tbl>"#,
            grid.iter().sum::<i64>(),
            if first == 1 { "0420" } else { "0400" },
        ))?;
        for (index, row) in rows.iter().enumerate() {
            let row_node = self
                .docx
                .xml_mut(part)
                .fragment(if index < table.header_rows {
                    "<w:tr><w:trPr><w:tblHeader/></w:trPr></w:tr>"
                } else {
                    "<w:tr/>"
                })?;
            for placed in row {
                let cell = self.rich_cell(part, &grid[placed.start..placed.end], placed, lists)?;
                self.docx.xml_mut(part).append(row_node, cell);
            }
            self.docx.xml_mut(part).append(node, row_node);
        }
        Ok(Some(node))
    }

    fn rich_cell(
        &mut self,
        part: &str,
        grid: &[i64],
        placed: &Placed<'_>,
        lists: &mut Lists,
    ) -> Result<NodeId, String> {
        let width: i64 = grid.iter().sum();
        let mut props = format!(r#"<w:tcW w:w="{width}" w:type="dxa"/>"#);
        if grid.len() > 1 {
            props.push_str(&format!(r#"<w:gridSpan w:val="{}"/>"#, grid.len()));
        }
        match placed.cell {
            None => props.push_str("<w:vMerge/>"),
            Some(cell) if cell.rows > 1 => props.push_str(r#"<w:vMerge w:val="restart"/>"#),
            Some(_) => {}
        }
        if let Some(fill) = placed.cell.and_then(|c| c.fill) {
            props.push_str(&format!(
                r#"<w:shd w:val="clear" w:color="auto" w:fill="{}"/>"#,
                hex(fill)
            ));
        }
        match placed.cell.and_then(|c| c.vertical_align) {
            Some(VerticalAlign::Middle) => props.push_str(r#"<w:vAlign w:val="center"/>"#),
            Some(VerticalAlign::Bottom) => props.push_str(r#"<w:vAlign w:val="bottom"/>"#),
            Some(VerticalAlign::Top) | None => {}
        }
        let node = self
            .docx
            .xml_mut(part)
            .fragment(&format!("<w:tc><w:tcPr>{props}</w:tcPr></w:tc>"))?;
        let mut nodes = Vec::new();
        if let Some(cell) = placed.cell {
            let room = (width as f32 / 20.0 - CELL_SIDES).max(20.0);
            nodes = self.rich_blocks(part, room, &cell.blocks, lists)?;
        }
        let xml = self.docx.xml_mut(part);
        for new in &nodes {
            xml.append(node, *new);
            if !xml.is(*new, "p") {
                continue;
            }
            let props = xml.ensure_first(*new, "pPr")?;
            if xml.child(props, "spacing").is_none() {
                format::put(xml, props, r#"<w:spacing w:before="0" w:after="0"/>"#, PARA)?;
            }
            if let Some(align) = placed.cell.and_then(|c| c.align)
                && xml.child(props, "jc").is_none()
            {
                let right_to_left = xml.child(props, "bidi").is_some();
                format::align(xml, props, side(align, right_to_left), PARA)?;
            }
        }
        // A cell has to end with a paragraph.
        if nodes.last().is_none_or(|last| !xml.is(*last, "p")) {
            let end =
                xml.fragment(r#"<w:p><w:pPr><w:spacing w:before="0" w:after="0"/></w:pPr></w:p>"#)?;
            xml.append(node, end);
        }
        Ok(node)
    }
}

fn text_format(look: &Look, kind: Kind) -> TextFormat {
    // The style of a heading or of code has these.
    let in_style = matches!(kind, Kind::Title | Kind::Subtitle | Kind::Heading(_));
    let has_font = in_style || kind == Kind::Code;
    let on = |is_on: bool| is_on.then_some(true);
    TextFormat {
        bold: on(look.bold && !in_style),
        italic: on(look.italic),
        underline: on(look.underline),
        strike: on(look.strike),
        superscript: on(look.superscript),
        subscript: on(look.subscript && !look.superscript),
        code: on(look.code && kind != Kind::Code),
        color: look.color.filter(|_| !in_style).map(hex),
        font: look
            .font
            .as_ref()
            .filter(|f| !has_font && !look.code && !f.trim().is_empty())
            .map(|f| f.to_string()),
        size: look
            .size
            .filter(|s| !has_font && (1.0..=1638.0).contains(s)),
        ..TextFormat::default()
    }
}

/// Finds the columns each cell covers. Columns in which no cell begins are joined to the one before,
/// so a cell that claims to cover a thousand columns doesn't make them.
fn placed<'a>(table: &'a Table) -> (Vec<Vec<Placed<'a>>>, usize) {
    // Rows still covered below a cell, and the cell's columns.
    let mut open: Vec<(usize, usize, usize)> = Vec::new();
    let mut rows = Vec::with_capacity(table.rows.len());
    let mut starts = BTreeSet::new();
    for row in &table.rows {
        let mut placed: Vec<Placed<'a>> = Vec::with_capacity(row.len());
        let covered = std::mem::take(&mut open);
        for (left, start, end) in covered {
            placed.push(Placed {
                start,
                end,
                cell: None,
            });
            if left > 1 {
                open.push((left - 1, start, end));
            }
        }
        placed.sort_by_key(|p| p.start);
        let mut taken = std::mem::take(&mut placed).into_iter().peekable();
        let mut column = 0;
        for cell in row {
            while let Some(above) = taken.next_if(|t| t.start <= column) {
                column = above.end;
                placed.push(above);
            }
            let mut end = column + cell.columns.max(1);
            if let Some(above) = taken.peek() {
                end = end.min(above.start);
            }
            placed.push(Placed {
                start: column,
                end,
                cell: Some(cell),
            });
            if cell.rows > 1 {
                open.push((cell.rows - 1, column, end));
            }
            column = end;
        }
        placed.extend(taken);
        starts.extend(placed.iter().map(|p| p.start));
        rows.push(placed);
    }
    let starts: Vec<usize> = starts.into_iter().collect();
    let columns = starts.len();
    let place = |column: usize| starts.partition_point(|s| *s < column);
    let filled = rows.into_iter().map(|row| {
        let mut out: Vec<Placed<'a>> = Vec::with_capacity(row.len());
        let mut next = 0;
        for cell in row {
            let (start, end) = (place(cell.start), place(cell.end));
            out.extend((next..start).map(blank));
            out.push(Placed { start, end, ..cell });
            next = end;
        }
        out.extend((next..columns).map(blank));
        out
    });
    (filled.collect(), columns)
}

static BLANK: Cell = Cell {
    blocks: Vec::new(),
    columns: 1,
    rows: 1,
    fill: None,
    align: None,
    vertical_align: None,
    lines: [None; 4],
};

fn blank<'a>(column: usize) -> Placed<'a> {
    Placed {
        start: column,
        end: column + 1,
        cell: Some(&BLANK),
    }
}

/// The column widths in twentieths of a point.
fn grid(table: &Table, rows: &[Vec<Placed<'_>>], columns: usize, room: f32) -> Vec<i64> {
    let given = table.widths.iter().filter(|w| **w > 0.0).count();
    let known = given == columns && table.widths.len() == columns;
    let widths: Vec<f32> = if known {
        table.widths.clone()
    } else {
        let specs: Vec<Vec<CellSpec>> = rows
            .iter()
            .map(|row| {
                let spec = |p: &Placed<'_>| CellSpec {
                    runs: plain(p.cell.map(Cell::text).unwrap_or_default()),
                    columns: p.end - p.start,
                    ..CellSpec::default()
                };
                row.iter().map(spec).collect()
            })
            .collect();
        // About the width of a letter, and the sides of the cell.
        let natural = natural_widths(&specs, columns);
        natural.into_iter().map(|w| w * 6.0 + 6.0).collect()
    };
    let total: f32 = widths.iter().sum();
    let scale = (room / total).min(1.0);
    let twips = |w: &f32| ((w * scale * 20.0).round() as i64).max(20);
    widths.iter().map(twips).collect()
}

// --- From a document ------------------------------------------------------------------------

impl Copied {
    /// The content as other programs understand it.
    pub fn rich(&self) -> Rich {
        let mut reading = Reading {
            docx: &self.docx,
            part: &self.part,
            out: Rich::default(),
            numbers: HashMap::new(),
            last: HashMap::new(),
        };
        let xml = self.docx.xml(&self.part);
        let mut reader = self.docx.reader(&self.part);
        let is_numbered = self
            .nodes
            .iter()
            .flat_map(|n| xml.descendants(*n))
            .any(|n| xml.is(n, "p") && reader.one_para(n).label.is_some_and(|l| !l.bullet));
        if is_numbered {
            reading.count(&if self.part == self.docx.main {
                self.docx.body_blocks()
            } else {
                self.docx.part_blocks(&self.part)
            });
        }
        let mut blocks = Vec::new();
        for node in &self.nodes {
            reading.node(&mut reader, *node, &mut blocks);
        }
        reading.out.blocks = blocks;
        reading.out
    }
}

struct Reading<'a> {
    docx: &'a Docx,
    part: &'a str,
    out: Rich,
    /// The number of each list item, in lists that count.
    numbers: HashMap<NodeId, i64>,
    /// The last number written of each list and level.
    last: HashMap<(i64, usize), i64>,
}

impl Reading<'_> {
    /// Notes the numbers of list items. An item's number depends on all the ones before it.
    fn count(&mut self, blocks: &[content::Block]) {
        for block in blocks {
            match block {
                content::Block::Para(p) => {
                    let level = p.props.num_level.unwrap_or(0);
                    let definition = p
                        .props
                        .num_id
                        .and_then(|id| self.docx.formats.numbering.level(id, level));
                    let Some(label) = p.label.as_ref().filter(|l| !l.bullet) else {
                        continue;
                    };
                    let text = label.text.trim_end_matches(|c: char| !c.is_ascii_digit());
                    let digits = text.rsplit(|c: char| !c.is_ascii_digit()).next();
                    if definition.is_some_and(|d| d.format == "decimal")
                        && let Some(number) = digits.and_then(|d| d.parse().ok())
                    {
                        self.numbers.insert(p.node, number);
                    }
                }
                content::Block::Table(t) => {
                    for cell in t.rows.iter().flat_map(|r| &r.cells) {
                        self.count(&cell.blocks);
                    }
                }
            }
        }
    }

    fn node(&mut self, reader: &mut ContentReader<'_>, node: NodeId, out: &mut Vec<Block>) {
        let xml = self.docx.xml(self.part);
        match xml.tag(node) {
            "p" => {
                let para = reader.one_para(node);
                self.paragraph(&para, out);
            }
            "tbl" => {
                let table = reader.one_table(node);
                self.table(&table, out);
            }
            _ => {
                let inside = xml.child(node, "sdtContent").unwrap_or(node);
                let blocks = reader.blocks(inside, None);
                self.blocks(&blocks, out);
            }
        }
    }

    fn blocks(&mut self, blocks: &[content::Block], out: &mut Vec<Block>) {
        for block in blocks {
            match block {
                content::Block::Para(p) => self.paragraph(p, out),
                content::Block::Table(t) => self.table(t, out),
            }
        }
    }

    fn paragraph(&mut self, p: &Para, out: &mut Vec<Block>) {
        let right_to_left = p.props.bidi == Some(true);
        let is_line = p.text.is_empty()
            && p.label.is_none()
            && [&p.props.bottom, &p.props.top]
                .iter()
                .any(|b| b.as_ref().is_some_and(is_drawn));
        if is_line {
            out.push(Block::Rule);
            return;
        }
        let kind = self.kind(p);
        let mut new = Paragraph {
            kind,
            align: match (p.props.justify, right_to_left) {
                (Some(Justify::Center), _) => Some(html::Align::Center),
                (Some(Justify::Both), _) => Some(html::Align::Justify),
                (Some(Justify::Right | Justify::End), false)
                | (Some(Justify::Left | Justify::Start) | None, true) => Some(html::Align::Right),
                (Some(Justify::Right | Justify::End), true) => Some(html::Align::Left),
                (Some(Justify::Left | Justify::Start) | None, false) => None,
            },
            right_to_left,
            page_break: p.props.page_break_before == Some(true),
            list: self.mark(p),
            inlines: Vec::new(),
        };
        for piece in &p.pieces {
            self.piece(p, piece, &mut new.inlines);
        }
        out.push(Block::Paragraph(new));
    }

    fn kind(&self, p: &Para) -> Kind {
        let styles = &self.docx.formats.styles;
        let Some(id) = p.props.style.as_deref() else {
            return Kind::Body;
        };
        for style in styles.chain(id) {
            match style.name.to_lowercase().as_str() {
                "title" => return Kind::Title,
                "subtitle" => return Kind::Subtitle,
                "quote" | "intense quote" => return Kind::Quote,
                "code" | "html preformatted" => return Kind::Code,
                _ => {}
            }
        }
        match styles.heading_level(id) {
            Some(level) => Kind::Heading((level as u8 + 1).min(6)),
            None => Kind::Body,
        }
    }

    fn mark(&mut self, p: &Para) -> Option<ListMark> {
        let label = p.label.as_ref()?;
        let list = p.props.num_id.filter(|id| *id > 0)?;
        let level = p.props.num_level.unwrap_or(0).min(8);
        let number = self.numbers.get(&p.node).copied();
        let before = self.last.get(&(list, level)).copied().unwrap_or(0);
        if let Some(number) = number {
            self.last.insert((list, level), number);
        }
        for deeper in level + 1..9 {
            self.last.remove(&(list, deeper));
        }
        Some(ListMark {
            list: usize::try_from(list).ok()?,
            level: level as u8,
            ordered: !label.bullet,
            start: number.filter(|n| *n != before + 1),
            continues: false,
        })
    }

    fn piece(&mut self, p: &Para, piece: &Piece, out: &mut Vec<Inline>) {
        let text = match &piece.kind {
            PieceKind::Text | PieceKind::Tab | PieceKind::Break => p.text[piece.start..piece.end]
                .replace([content::PAGE_BREAK, content::COLUMN_BREAK], "\n"),
            PieceKind::Math(text) => text.clone(),
            PieceKind::Object(object) => {
                let link = piece.link.clone();
                match self.picture(object, link) {
                    Some(picture) => out.push(Inline::Picture(picture)),
                    None => self.out.skipped_pictures += 1,
                }
                return;
            }
            _ => return,
        };
        let text = if piece.props.caps == Some(true) {
            text.to_uppercase()
        } else {
            text
        };
        if text.is_empty() {
            return;
        }
        let look = look(&piece.props, piece.link.is_some());
        if let Some(Inline::Text(last)) = out.last_mut()
            && last.look == look
            && last.link == piece.link
        {
            last.text.push_str(&text);
            return;
        }
        out.push(Inline::Text(html::Span {
            text,
            look,
            link: piece.link.clone(),
        }));
    }

    fn picture(&self, object: &content::Object, link: Option<Arc<str>>) -> Option<html::Picture> {
        let [shape] = &object.shapes[..] else {
            return None;
        };
        let ShapeKind::Picture {
            part: Some(part),
            crop,
        } = &shape.kind
        else {
            return None;
        };
        let bytes = self.docx.package.read(part).ok()?;
        image_size(&bytes)?;
        let is_whole = crop.iter().all(|c| c.abs() < 0.001);
        Some(html::Picture {
            bytes,
            width: Some(object.width),
            // The whole picture has other proportions than the part of it on show.
            height: is_whole.then_some(object.height),
            alt: object.alt.clone(),
            link,
        })
    }

    fn table(&mut self, t: &content::Table, out: &mut Vec<Block>) {
        let mut has_borders = false;
        let mut rows = Vec::with_capacity(t.rows.len());
        for row in &t.rows {
            let mut cells = Vec::with_capacity(row.cells.len());
            let mut column = 0;
            for cell in &row.cells {
                if cell.column > column {
                    cells.push(Cell {
                        columns: cell.column - column,
                        ..Cell::default()
                    });
                }
                column = cell.column + cell.span.max(1);
                if cell.rows == 0 {
                    continue;
                }
                let b = &cell.borders;
                has_borders |= [&b.top, &b.left, &b.bottom, &b.right]
                    .iter()
                    .any(|b| b.as_ref().is_some_and(is_drawn));
                let mut blocks = Vec::new();
                self.blocks(&cell.blocks, &mut blocks);
                cells.push(Cell {
                    blocks,
                    columns: cell.span.max(1),
                    rows: cell.rows,
                    fill: cell.fill.map(rgb),
                    align: None,
                    vertical_align: match cell.align {
                        CellAlign::Top => Some(VerticalAlign::Top),
                        CellAlign::Center => Some(VerticalAlign::Middle),
                        CellAlign::Bottom => Some(VerticalAlign::Bottom),
                    },
                    lines: [None; 4],
                });
            }
            rows.push(cells);
        }
        out.push(Block::Table(Table {
            rows,
            widths: t.grid.clone(),
            header_rows: t.rows.iter().take_while(|r| r.header).count(),
            has_borders,
        }));
    }
}

fn rgb(color: Color) -> [u8; 3] {
    [color.r, color.g, color.b]
}

fn is_drawn(border: &Border) -> bool {
    border.width > 0.0
}

fn look(props: &RunProps, is_link: bool) -> Look {
    let color = props.color.flatten().map(rgb);
    Look {
        bold: props.bold == Some(true),
        italic: props.italic == Some(true),
        underline: props.underline == Some(true) && !is_link,
        strike: props.strike == Some(true),
        superscript: props.vert_align == Some(VertAlign::Super),
        subscript: props.vert_align == Some(VertAlign::Sub),
        code: false,
        color: color.filter(|c| *c != [0, 0, 0] && !is_link),
        highlight: props.highlight.flatten().or(props.fill.flatten()).map(rgb),
        font: props.font.as_deref().map(Arc::from),
        size: props.size.map(|s| (s * 2.0).round() / 2.0),
    }
}
