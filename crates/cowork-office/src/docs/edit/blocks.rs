//! Builds new content, and inserts, deletes, and moves blocks.

use crate::docs::content::{Block, TableWidth};
use crate::docs::package::image_size;
use crate::docs::styles::StyleKind;
use crate::docs::xml::{NodeId, Xml, escape};

use super::format::{self, CELL, PARA, SECTION, TABLE};
use super::spec::{Align, BlockSpec, CellSpec, Run, TextFormat, text_or_runs};
use super::styles::Numbers;
use super::text::{mark_paragraph, mark_run_text, prune, remove_property, runs_of};
use super::{At, Editor};

/// Largest table an operation can add.
pub(super) const MAX_CELLS: usize = 20_000;

/// A paragraph that is a line across the page.
pub(super) const DIVIDER: &str = r#"<w:p><w:pPr><w:pBdr><w:bottom w:val="single" w:sz="4" w:space="1" w:color="BFC5CD"/></w:pBdr><w:spacing w:before="60" w:after="200"/></w:pPr></w:p>"#;

/// Where new blocks go: before or after a block.
#[derive(Debug, Clone)]
pub struct Place {
    pub at: At,
    pub before: bool,
}

/// A new block, and work that can only be done once it is in the document.
struct Built {
    node: NodeId,
    after: After,
}

enum After {
    Nothing,
    Section(Option<String>, super::spec::PageSpec),
    Contents(Option<String>, usize),
}

impl From<NodeId> for Built {
    fn from(node: NodeId) -> Self {
        Self {
            node,
            after: After::Nothing,
        }
    }
}

fn is_number(text: &str) -> bool {
    let text = text.trim().trim_matches([
        '(', ')', '$', '\u{20ac}', '\u{a3}', '%', '+', '-', '\u{2212}', '~',
    ]);
    text.starts_with(|c: char| c.is_ascii_digit())
        && text.chars().all(|c| {
            c.is_ascii_digit() || matches!(c, '.' | ',' | ' ' | '%' | 'x' | 'k' | 'K' | 'M' | 'B')
        })
}

fn joined(runs: &[Run]) -> String {
    runs.iter().map(|r| r.text.as_str()).collect()
}

impl Editor {
    /// The width text has at a block, in points.
    pub(super) fn room(&self, at: &At) -> f32 {
        let xml = self.docx.xml(&at.part);
        let cell = xml.ancestors(at.node).find(|a| xml.is(*a, "tc"));
        if let Some(cell) = cell {
            let width = xml
                .path(cell, &["tcPr", "tcW"])
                .filter(|w| xml.attr(*w, "type").as_deref() != Some("pct"))
                .and_then(|w| crate::docs::props::twips(&xml.attr(w, "w")?));
            return (width.unwrap_or(150.0) - 11.0).max(20.0);
        }
        let sections = self.docx.sections();
        let section = self
            .section_at(at)
            .unwrap_or(sections.len().saturating_sub(1));
        sections
            .get(section)
            .and_then(|s| s.columns.first())
            .map_or(468.0, |c| c.0)
    }

    /// The section a block of the body is in.
    pub(super) fn section_at(&self, at: &At) -> Option<usize> {
        if at.part != self.docx.main {
            return None;
        }
        let xml = self.docx.xml(&at.part);
        let body = self.docx.body();
        let top = |node: NodeId| {
            let child = std::iter::once(node)
                .chain(xml.ancestors(node))
                .find(|n| xml.parent(*n) == Some(body))?;
            Some(xml.index_in_parent(child))
        };
        let mine = top(at.node)?;
        self.docx.sections().iter().position(|s| match s.node {
            Some(node) => top(node).is_none_or(|end| end >= mine),
            None => true,
        })
    }

    fn paragraph(
        &mut self,
        part: &str,
        style: Option<&str>,
        runs: &[Run],
    ) -> Result<NodeId, String> {
        let node = self.docx.xml_mut(part).fragment("<w:p/>")?;
        if let Some(style) = style {
            self.set_style(part, node, style)?;
        }
        self.fill(part, node, runs)?;
        Ok(node)
    }

    /// Puts runs into a new, empty paragraph.
    pub(super) fn fill(&mut self, part: &str, para: NodeId, runs: &[Run]) -> Result<(), String> {
        let track = std::mem::replace(&mut self.track, false);
        let at = At {
            part: part.to_owned(),
            node: para,
        };
        let result = self.insert_runs(&at, 0, runs);
        self.track = track;
        result
    }

    fn build(&mut self, part: &str, room: f32, spec: &BlockSpec) -> Result<Vec<Built>, String> {
        let body =
            |text: &Option<String>, runs: &Vec<Run>| text_or_runs(text.clone(), runs.clone());
        Ok(match spec {
            BlockSpec::Paragraph {
                text,
                runs,
                style,
                paragraph_format: format,
            } => {
                let style = style.as_deref().or(format.style.as_deref());
                let node = self.paragraph(part, style, &body(text, runs))?;
                self.format_node(part, node, format)?;
                vec![node.into()]
            }
            BlockSpec::Heading { text, runs, level } => {
                if !(1..=9).contains(level) {
                    return Err(format!("{level} is not a heading level. Use 1 to 6."));
                }
                let style = format!("Heading {level}");
                vec![self.paragraph(part, Some(&style), &body(text, runs))?.into()]
            }
            BlockSpec::List {
                ordered,
                items,
                start,
            } => {
                let id = self.list(if *ordered {
                    Numbers::From(start.unwrap_or(1))
                } else {
                    Numbers::Bullets
                })?;
                let mut out: Vec<Built> = Vec::with_capacity(items.len());
                for item in items {
                    let node = self.paragraph(part, None, &item.runs)?;
                    self.set_number(part, node, Some((id, item.level)))?;
                    out.push(node.into());
                }
                out
            }
            BlockSpec::Table {
                rows,
                header,
                widths,
                column_align: align,
                style,
                caption,
            } => {
                let style = style.as_deref().unwrap_or("Clean Table");
                let node = self.table(part, room, rows, *header, widths, align, style)?;
                let mut out = Vec::new();
                if let Some(caption) = caption {
                    let above = self.caption(part, caption)?;
                    let xml = self.docx.xml_mut(part);
                    let props = xml.ensure_first(above, "pPr")?;
                    format::put(xml, props, "<w:keepNext/>", PARA)?;
                    out.push(above.into());
                }
                out.push(node.into());
                // Text right below a table needs some air, and tables must not touch.
                let gap = self.docx.xml_mut(part).fragment(
                    r#"<w:p><w:pPr><w:spacing w:before="0" w:after="0" w:line="220" w:lineRule="exact"/></w:pPr></w:p>"#,
                )?;
                out.push(gap.into());
                out
            }
            BlockSpec::Image {
                path,
                width,
                height,
                alt,
                align,
                caption,
            } => {
                let node = self.docx.xml_mut(part).fragment("<w:p/>")?;
                let run = self.picture(part, room, path, (*width, *height), alt.as_deref())?;
                let xml = self.docx.xml_mut(part);
                xml.append(node, run);
                let props = xml.ensure_first(node, "pPr")?;
                format::align(xml, props, align.unwrap_or(Align::Center), PARA)?;
                let mut out = Vec::new();
                match caption {
                    Some(text) => {
                        format::put(xml, props, "<w:keepNext/>", PARA)?;
                        out.push(node.into());
                        let below = self.caption(part, text)?;
                        let xml = self.docx.xml_mut(part);
                        let props = xml.ensure_first(below, "pPr")?;
                        format::align(xml, props, align.unwrap_or(Align::Center), PARA)?;
                        out.push(below.into());
                    }
                    None => out.push(node.into()),
                }
                out
            }
            BlockSpec::Quote { text, runs } => {
                vec![self.paragraph(part, Some("Quote"), &body(text, runs))?.into()]
            }
            BlockSpec::Code { text } => {
                let runs = super::spec::plain(text.trim_end().to_owned());
                vec![self.paragraph(part, Some("Code"), &runs)?.into()]
            }
            BlockSpec::Callout { text, runs, title } => {
                let mut content = Vec::new();
                if let Some(title) = title {
                    content.push(Run {
                        text: format!("{title}\n"),
                        format: TextFormat {
                            bold: Some(true),
                            ..TextFormat::default()
                        },
                    });
                }
                content.extend(body(text, runs));
                vec![self.paragraph(part, Some("Callout"), &content)?.into()]
            }
            BlockSpec::Divider {} => vec![
self.docx.xml_mut(part).fragment(DIVIDER)?.into(),
            ],
            BlockSpec::PageBreak {} => vec![
                self.docx
                    .xml_mut(part)
                    .fragment(r#"<w:p><w:pPr><w:spacing w:after="0"/></w:pPr><w:r><w:br w:type="page"/></w:r></w:p>"#)?
                    .into(),
            ],
            BlockSpec::SectionBreak { begins: start, page } => vec![Built {
                node: self.docx.xml_mut(part).fragment("<w:p/>")?,
                after: After::Section(start.clone(), page.clone()),
            }],
            BlockSpec::TableOfContents { title, levels } => vec![Built {
                node: self.docx.xml_mut(part).fragment("<w:p/>")?,
                after: After::Contents(title.clone(), levels.unwrap_or(3)),
            }],
        })
    }

    fn caption(&mut self, part: &str, text: &str) -> Result<NodeId, String> {
        self.paragraph(part, Some("Caption"), &super::spec::plain(text.to_owned()))
    }

    /// Applies paragraph formatting including its style.
    pub(super) fn format_node(
        &mut self,
        part: &str,
        para: NodeId,
        f: &super::spec::ParaFormat,
    ) -> Result<(), String> {
        if let Some(style) = &f.style {
            self.set_style(part, para, style)?;
        }
        let plain = super::spec::ParaFormat {
            style: None,
            ..f.clone()
        };
        if plain != super::spec::ParaFormat::default() {
            let xml = self.docx.xml_mut(part);
            let props = xml.ensure_first(para, "pPr")?;
            format::paragraph(xml, props, f)?;
        }
        Ok(())
    }

    #[expect(clippy::too_many_arguments, reason = "the fields of one table block")]
    fn table(
        &mut self,
        part: &str,
        room: f32,
        rows: &[Vec<CellSpec>],
        header: bool,
        widths: &[f32],
        align: &[Align],
        style: &str,
    ) -> Result<NodeId, String> {
        let columns = rows
            .iter()
            .map(|r| r.iter().map(|c| c.columns.max(1)).sum::<usize>())
            .max()
            .unwrap_or(0);
        if rows.is_empty() || columns == 0 {
            return Err("A table needs at least one row with one cell.".into());
        }
        if rows.len() * columns > MAX_CELLS || columns > 63 {
            return Err(format!(
                "The table is too large: at most 63 columns and {MAX_CELLS} cells."
            ));
        }
        if !widths.is_empty() && widths.len() != columns {
            return Err(format!(
                "\"widths\" has {} values, but the table has {columns} columns.",
                widths.len()
            ));
        }
        let widths = if widths.is_empty() {
            natural_widths(rows, columns)
        } else {
            widths.iter().map(|w| w.max(0.1)).collect()
        };
        let total: f32 = widths.iter().sum();
        let grid: Vec<i64> = widths
            .iter()
            .map(|w| (w / total * room * 20.0).round() as i64)
            .collect();
        let numeric: Vec<bool> = (0..columns)
            .map(|c| {
                let mut any = false;
                rows.iter().skip(usize::from(header)).all(|r| {
                    let text = r.get(c).map(|c| joined(&c.runs)).unwrap_or_default();
                    any |= !text.trim().is_empty();
                    text.trim().is_empty() || is_number(&text)
                }) && any
            })
            .collect();
        let style = self.style_id(style, StyleKind::Table)?;
        let cols: String = grid
            .iter()
            .map(|w| format!(r#"<w:gridCol w:w="{w}"/>"#))
            .collect();
        let first = u8::from(header);
        let xml = self.docx.xml_mut(part);
        let table = xml.fragment(&format!(
            r#"<w:tbl><w:tblPr><w:tblStyle w:val="{}"/><w:tblW w:w="{}" w:type="dxa"/><w:tblLayout w:type="fixed"/><w:tblLook w:val="{}" w:firstRow="{first}" w:lastRow="0" w:firstColumn="0" w:lastColumn="0" w:noHBand="0" w:noVBand="1"/></w:tblPr><w:tblGrid>{cols}</w:tblGrid></w:tbl>"#,
            escape(&style),
            grid.iter().sum::<i64>(),
            if header { "0420" } else { "0400" },
        ))?;
        // Columns still covered by a cell that spans rows: rows left and columns.
        let mut open: Vec<(usize, usize)> = vec![(0, 0); columns];
        for (index, row) in rows.iter().enumerate() {
            let is_header = header && index == 0;
            let xml = self.docx.xml_mut(part);
            let node = xml.fragment(if is_header {
                "<w:tr><w:trPr><w:cantSplit/><w:tblHeader/></w:trPr></w:tr>"
            } else {
                "<w:tr><w:trPr><w:cantSplit/></w:trPr></w:tr>"
            })?;
            xml.append(table, node);
            let mut cells = row.iter();
            let mut column = 0;
            while column < columns {
                if open[column].0 > 0 {
                    let (left, span) = open[column];
                    open[column].0 = left - 1;
                    let cell = self.cell(
                        part,
                        &grid[column..column + span],
                        &CellSpec::default(),
                        None,
                    )?;
                    let xml = self.docx.xml_mut(part);
                    let props = xml.ensure_first(cell, "tcPr")?;
                    format::put(xml, props, "<w:vMerge/>", CELL)?;
                    xml.append(node, cell);
                    column += span;
                    continue;
                }
                let blank = CellSpec::default();
                let spec = cells.next().unwrap_or(&blank);
                let span = spec.columns.clamp(1, columns - column);
                let side = align.get(column).copied().or_else(|| {
                    (align.is_empty() && numeric[column] && span == 1).then_some(Align::Right)
                });
                let cell = self.cell(part, &grid[column..column + span], spec, side)?;
                let xml = self.docx.xml_mut(part);
                if spec.rows > 1 {
                    open[column] = (spec.rows - 1, span);
                    let props = xml.ensure_first(cell, "tcPr")?;
                    format::put(xml, props, r#"<w:vMerge w:val="restart"/>"#, CELL)?;
                }
                xml.append(node, cell);
                column += span;
            }
        }
        Ok(table)
    }

    /// A new table cell. `grid` holds the widths of the columns it covers.
    pub(super) fn cell(
        &mut self,
        part: &str,
        grid: &[i64],
        spec: &CellSpec,
        align: Option<Align>,
    ) -> Result<NodeId, String> {
        let span = if grid.len() > 1 {
            format!(r#"<w:gridSpan w:val="{}"/>"#, grid.len())
        } else {
            String::new()
        };
        let xml = self.docx.xml_mut(part);
        let cell = xml.fragment(&format!(
            r#"<w:tc><w:tcPr><w:tcW w:w="{}" w:type="dxa"/>{span}</w:tcPr><w:p/></w:tc>"#,
            grid.iter().sum::<i64>()
        ))?;
        let para = xml.child(cell, "p").ok_or("The new cell is damaged.")?;
        self.fill(part, para, &spec.runs)?;
        let mut look = spec.format.clone();
        look.align = look.align.or(align);
        self.format_cell(part, cell, &look)?;
        Ok(cell)
    }

    /// A run with an inline picture.
    fn picture(
        &mut self,
        part: &str,
        room: f32,
        path: &str,
        size: (Option<f32>, Option<f32>),
        alt: Option<&str>,
    ) -> Result<NodeId, String> {
        let bytes = self.loaded_picture(path)?;
        let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
        self.picture_run(part, room, (&bytes, name), size, alt.unwrap_or_default())
    }

    /// A run with an inline picture, from its bytes and name.
    pub(super) fn picture_run(
        &mut self,
        part: &str,
        room: f32,
        (bytes, name): (&[u8], &str),
        size: (Option<f32>, Option<f32>),
        alt: &str,
    ) -> Result<NodeId, String> {
        let (id, natural) = self.store_bytes(part, bytes, name)?;
        let ratio = natural.1 / natural.0;
        let (width, height) = match size {
            (Some(w), Some(h)) => (w, h),
            (Some(w), None) => (w, w * ratio),
            (None, Some(h)) => (h / ratio, h),
            (None, None) => {
                let scale = (room / natural.0).min(560.0 / natural.1).min(1.0);
                (natural.0 * scale, natural.1 * scale)
            }
        };
        if !(1.0..=1584.0).contains(&width) || !(1.0..=1584.0).contains(&height) {
            return Err("A picture's width and height must be 1 to 1584 points.".into());
        }
        let emu = |points: f32| (points * 12_700.0).round() as i64;
        let number = self.next_drawing();
        let (cx, cy) = (emu(width), emu(height));
        self.docx.xml_mut(part).fragment(&format!(
            r#"<w:r><w:drawing><wp:inline distT="0" distB="0" distL="0" distR="0"><wp:extent cx="{cx}" cy="{cy}"/><wp:docPr id="{number}" name="Picture {number}" descr="{}"/><wp:cNvGraphicFramePr><a:graphicFrameLocks noChangeAspect="1"/></wp:cNvGraphicFramePr><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:pic><pic:nvPicPr><pic:cNvPr id="{number}" name="{}"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed="{id}"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r>"#,
            escape(alt),
            escape(name),
        ))
    }

    /// Adds a picture's bytes. Returns its relationship and size in points at 96 dots per inch.
    pub(super) fn store_picture(
        &mut self,
        part: &str,
        path: &str,
    ) -> Result<(String, (f32, f32)), String> {
        let bytes = self.loaded_picture(path)?;
        self.store_bytes(part, &bytes, path)
    }

    fn loaded_picture(&self, path: &str) -> Result<std::sync::Arc<[u8]>, String> {
        let picture = self.options.pictures.get(path).cloned();
        picture.ok_or_else(|| format!("The picture {path} was not loaded."))
    }

    fn store_bytes(
        &mut self,
        part: &str,
        bytes: &[u8],
        source: &str,
    ) -> Result<(String, (f32, f32)), String> {
        let (width, height) = image_size(bytes)
            .ok_or_else(|| format!("{source} is not a PNG, JPEG, or GIF picture."))?;
        let name = self.docx.package.add_image(bytes)?;
        let id = self.docx.package.relate(part, "image", &name, false)?;
        Ok((id, (width as f32 * 0.75, height as f32 * 0.75)))
    }

    pub(super) fn next_drawing(&mut self) -> u64 {
        if self.next_drawing == 0 {
            let used = self.docx.parts.values().flat_map(|p| {
                let xml = &p.xml;
                xml.descendants(xml.root())
                    .into_iter()
                    .filter(|n| xml.is(*n, "wp:docPr"))
                    .filter_map(|n| xml.attr(n, "id")?.parse::<u64>().ok())
                    .collect::<Vec<_>>()
            });
            self.next_drawing = used.max().unwrap_or(0).min(1 << 30);
        }
        self.next_drawing += 1;
        self.next_drawing
    }

    /// Adds blocks and returns them.
    pub(super) fn insert(
        &mut self,
        place: &Place,
        specs: &[BlockSpec],
    ) -> Result<Vec<NodeId>, String> {
        let part = place.at.part.clone();
        let room = self.room(&place.at);
        let mut built = Vec::new();
        for (index, spec) in specs.iter().enumerate() {
            let mut blocks = self.build(&part, room, spec).map_err(|e| {
                if specs.len() > 1 {
                    format!("block {}: {e}", index + 1)
                } else {
                    e
                }
            })?;
            let outside = part != self.docx.main || self.in_cell(&place.at);
            if outside && blocks.iter().any(|b| !matches!(b.after, After::Nothing)) {
                return Err("Section breaks and tables of contents go in the body of the document, not in a table, header, or footer.".into());
            }
            built.append(&mut blocks);
        }
        if built.is_empty() {
            return Err("There is nothing to insert. Pass \"blocks\" or \"markdown\".".into());
        }
        let mut last: Option<NodeId> = None;
        for item in &built {
            let xml = self.docx.xml_mut(&part);
            match last {
                Some(last) => xml.insert_after(last, item.node),
                None if place.before => xml.insert_before(place.at.node, item.node),
                None => xml.insert_after(place.at.node, item.node),
            }
            last = Some(item.node);
        }
        let mut nodes = Vec::with_capacity(built.len());
        for item in built {
            let at = At {
                part: part.clone(),
                node: item.node,
            };
            match item.after {
                After::Nothing => {
                    if self.track {
                        self.mark_new(&at)?;
                    }
                    nodes.push(item.node);
                }
                After::Section(start, page) => {
                    self.section_break(&at, start.as_deref(), &page)?;
                    nodes.push(item.node);
                }
                After::Contents(title, levels) => {
                    nodes.push(self.contents(&at, title.as_deref(), levels)?);
                }
            }
        }
        self.name_blocks(&part);
        Ok(nodes)
    }

    fn in_cell(&self, at: &At) -> bool {
        let xml = self.docx.xml(&at.part);
        xml.ancestors(at.node).any(|a| xml.is(a, "tc"))
    }

    /// Marks a new block as a tracked insertion.
    pub(super) fn mark_new(&mut self, at: &At) -> Result<(), String> {
        for node in paragraphs_in(self.docx.xml(&at.part), at.node) {
            let tag = self.change_tag("ins");
            mark_paragraph(self.docx.xml_mut(&at.part), node, &tag)?;
            self.mark_added(&at.part, node)?;
        }
        for row in rows_in(self.docx.xml(&at.part), at.node) {
            self.mark_row(&at.part, row, "ins")?;
        }
        Ok(())
    }

    /// Marks what is in a paragraph or link as a tracked insertion, and leaves other marks where
    /// they are.
    fn mark_added(&mut self, part: &str, holder: NodeId) -> Result<(), String> {
        let mut wrapper = None;
        for item in self.docx.xml(part).elements(holder).collect::<Vec<_>>() {
            match self.docx.xml(part).tag(item) {
                "hyperlink" | "fldSimple" => self.mark_added(part, item)?,
                "r" | "sdt" | "smartTag" | "m:oMath" | "m:oMathPara" => {
                    if let Some(wrapper) = wrapper {
                        self.docx.xml_mut(part).append(wrapper, item);
                        continue;
                    }
                    let tag = self.change_tag("ins");
                    let xml = self.docx.xml_mut(part);
                    let new = xml.fragment(&tag)?;
                    xml.wrap(item, new);
                    wrapper = Some(new);
                    continue;
                }
                _ => {}
            }
            wrapper = None;
        }
        Ok(())
    }

    pub(super) fn mark_row(&mut self, part: &str, row: NodeId, change: &str) -> Result<(), String> {
        let tag = self.change_tag(change);
        let xml = self.docx.xml_mut(part);
        let props = match xml.child(row, "trPr") {
            Some(props) => props,
            None => {
                let props = xml.fragment("<w:trPr/>")?;
                let exception = xml.child(row, "tblPrEx");
                match exception {
                    Some(e) => xml.insert_after(e, props),
                    None => xml.insert(row, 0, props),
                }
                props
            }
        };
        let node = xml.fragment(&tag)?;
        xml.append(props, node);
        Ok(())
    }

    /// Removes blocks, or marks them as deleted when changes are tracked.
    pub(super) fn delete(&mut self, part: &str, nodes: &[NodeId]) -> Result<(), String> {
        if self.track {
            return self.mark_gone(part, nodes, false);
        }
        self.keep_markers(part, nodes)?;
        for node in nodes {
            self.keep_section(part, *node)?;
            let xml = self.docx.xml_mut(part);
            let parent = xml.parent(*node);
            // A paragraph that still ends a section stays, but empty.
            if xml.path(*node, &["pPr", "sectPr"]).is_some() {
                for child in xml.elements(*node).collect::<Vec<_>>() {
                    if !xml.is(child, "pPr") {
                        xml.detach(child);
                    }
                }
                continue;
            }
            xml.detach(*node);
            if let Some(parent) = parent {
                self.close(part, parent)?;
            }
        }
        Ok(())
    }

    /// The blocks between two paragraphs, or `None` when they are not in the same place.
    pub fn between(&self, from: &At, to: &At) -> Option<Vec<NodeId>> {
        let xml = self.docx.xml(&from.part);
        let parent = xml.parent(from.node).filter(|_| from.part == to.part)?;
        if xml.parent(to.node) != Some(parent) {
            return None;
        }
        let inside = xml.index_in_parent(from.node) + 1..xml.index_in_parent(to.node);
        let blocks: Vec<NodeId> = xml.children(parent).get(inside)?.to_vec();
        if blocks.iter().any(|n| xml.is(*n, "sdt")) {
            return None;
        }
        let known = |n: &NodeId| matches!(xml.tag(*n), "p" | "tbl");
        Some(blocks.into_iter().filter(known).collect())
    }

    /// Deletes from a place in one paragraph to a place in a later one beside it, and joins what
    /// is left of the two. Section breaks between the places go too.
    pub fn delete_across(
        &mut self,
        (from, start): (&At, usize),
        (to, end): (&At, usize),
    ) -> Result<(), String> {
        let part = &from.part;
        let between = self
            .between(from, to)
            .ok_or("These paragraphs cannot be joined.")?;
        self.delete_range(from, start, self.para(from).text.len())?;
        self.delete_range(to, 0, end)?;
        if self.track {
            self.mark_gone(part, &between, true)?;
        } else {
            for node in &between {
                self.drop_section(part, *node)?;
            }
            self.delete(part, &between)?;
        }
        self.end_goes(from)
    }

    /// Marks blocks as deleted, and takes out what this author had only added. `sections` marks
    /// the section breaks in them too. Otherwise their paragraphs stay, but empty.
    fn mark_gone(&mut self, part: &str, nodes: &[NodeId], sections: bool) -> Result<(), String> {
        let fields = field_runs(self.docx.xml(part), nodes).whole;
        // From the end, because a paragraph can take in the one after it.
        for block in nodes.iter().rev() {
            for node in paragraphs_in(self.docx.xml(part), *block).into_iter().rev() {
                let at = At {
                    part: part.to_owned(),
                    node,
                };
                let para = self.para(&at);
                self.delete_range(&at, 0, para.text.len())?;
                for run in &fields {
                    if self.docx.xml(part).ancestors(*run).any(|a| a == node) {
                        self.mark_deleted(&at, *run)?;
                    }
                }
                if para.section.is_some() && !sections {
                    continue;
                }
                if node != *block || !self.is_own_end(&at) {
                    self.mark_end_deleted(&at)?;
                } else if is_bare(self.docx.xml(part), node) {
                    self.remove_bare(&at)?;
                } else {
                    // Its text was there before this author ended the paragraph after it.
                    self.end_goes(&at)?;
                }
            }
            for row in rows_in(self.docx.xml(part), *block) {
                let xml = self.docx.xml(part);
                if xml.path(row, &["trPr", "del"]).is_none() {
                    self.mark_row(part, row, "del")?;
                }
            }
        }
        Ok(())
    }

    /// Takes out a paragraph that has no text.
    pub(super) fn remove_bare(&mut self, at: &At) -> Result<(), String> {
        self.drop_section(&at.part, at.node)?;
        self.keep_markers(&at.part, &[at.node])?;
        let xml = self.docx.xml_mut(&at.part);
        let parent = xml.parent(at.node);
        xml.detach(at.node);
        match parent {
            Some(parent) => self.close(&at.part, parent),
            None => Ok(()),
        }
    }

    /// Takes the section break out of a paragraph. The text before it gets the page settings of
    /// the next section, which keeps the headers and footers it had from this one.
    pub(super) fn drop_section(&mut self, part: &str, node: NodeId) -> Result<(), String> {
        let Some(section) = self.docx.xml(part).path(node, &["pPr", "sectPr"]) else {
            return Ok(());
        };
        let sections = self.docx.sections();
        if let Some(index) = sections.iter().position(|s| s.node == Some(section)) {
            let next = self.section_node(index + 1)?;
            let xml = self.docx.xml_mut(part);
            let bands: Vec<NodeId> = xml
                .elements(section)
                .filter(|n| matches!(xml.tag(*n), "headerReference" | "footerReference"))
                .collect();
            for band in bands.into_iter().rev() {
                let known = xml
                    .all(next, xml.tag(band))
                    .any(|n| xml.attr(n, "type") == xml.attr(band, "type"));
                if !known {
                    xml.insert(next, 0, band);
                }
            }
        }
        remove_property(self.docx.xml_mut(part), section);
        Ok(())
    }

    /// Moves a section break out of a paragraph that is going away.
    fn keep_section(&mut self, part: &str, node: NodeId) -> Result<(), String> {
        let xml = self.docx.xml_mut(part);
        let Some(section) = xml.path(node, &["pPr", "sectPr"]) else {
            return Ok(());
        };
        let before = xml.parent(node).and_then(|p| {
            let index = xml.index_in_parent(node);
            xml.children(p)[..index]
                .iter()
                .copied()
                .rfind(|n| matches!(xml.tag(*n), "p" | "tbl" | "sdt"))
        });
        if let Some(before) = before
            && xml.is(before, "p")
            && xml.path(before, &["pPr", "sectPr"]).is_none()
        {
            let props = xml.ensure_first(before, "pPr")?;
            xml.put(props, section, PARA);
        }
        Ok(())
    }

    /// Keeps fields, bookmarks, and comments whose other end is outside the blocks being removed.
    fn keep_markers(&mut self, part: &str, going: &[NodeId]) -> Result<(), String> {
        let xml = self.docx.xml(part);
        let fields = field_runs(xml, going);
        let mut starts = fields.starts;
        let mut ends = fields.ends;
        let inside: Vec<NodeId> = going.iter().flat_map(|g| xml.descendants(*g)).collect();
        let mut kept = Vec::new();
        for item in unpaired(xml, &inside) {
            if xml.tag(item).starts_with("comment") {
                kept.extend(xml.attr(item, "id").map(|v| v.into_owned()));
            }
            starts.push(item);
        }
        let mut dropped = Vec::new();
        for item in inside.iter().filter(|n| xml.is(**n, "commentReference")) {
            let id = xml.attr(*item, "id").unwrap_or_default().into_owned();
            if !kept.contains(&id) {
                // A comment goes away with the text it was about.
                dropped.push(id);
            } else if let Some(run) = xml.parent(*item) {
                starts.push(run);
            }
        }
        if !starts.is_empty() || !ends.is_empty() {
            let order = paragraphs_in(xml, xml.root());
            let holder = |item: NodeId| {
                let para = xml.ancestors(item).find(|a| xml.is(*a, "p"));
                let para = para.or_else(|| paragraphs_in(xml, xml.parent(item)?).first().copied());
                order.iter().position(|p| Some(*p) == para)
            };
            let stays = |p: &&NodeId| !inside.contains(p);
            // What starts something goes to the next paragraph, and what ends it to the one before.
            let mut moves = Vec::new();
            for (items, forward) in [(&mut starts, true), (&mut ends, false)] {
                for item in items.drain(..) {
                    let Some(at) = holder(item) else {
                        continue;
                    };
                    let next = || order[at..].iter().find(stays).map(|p| (*p, true));
                    let before = || order[..at].iter().rfind(stays).map(|p| (*p, false));
                    let to = if forward {
                        next().or_else(before)
                    } else {
                        before().or_else(next)
                    };
                    moves.extend(to.map(|to| (item, to)));
                }
            }
            let xml = self.docx.xml_mut(part);
            let mut placed: Vec<(NodeId, usize)> = Vec::new();
            for (item, (to, front)) in moves {
                keep_field_marks(xml, item);
                if !front {
                    xml.append(to, item);
                    continue;
                }
                let index = match placed.iter_mut().find(|p| p.0 == to) {
                    Some((_, index)) => {
                        *index += 1;
                        *index
                    }
                    None => {
                        let first = usize::from(xml.child(to, "pPr").is_some());
                        placed.push((to, first));
                        first
                    }
                };
                xml.insert(to, index, item);
            }
        }
        for id in dropped {
            self.drop_comment(&id)?;
        }
        Ok(())
    }

    /// Makes sure a body or cell still ends with a paragraph.
    pub(super) fn close(&mut self, part: &str, parent: NodeId) -> Result<(), String> {
        let xml = self.docx.xml_mut(part);
        let holds_blocks = matches!(
            xml.tag(parent),
            "tc" | "body" | "hdr" | "ftr" | "footnote" | "endnote" | "comment" | "txbxContent"
        );
        let last = xml
            .elements(parent)
            .rfind(|n| matches!(xml.tag(*n), "p" | "tbl" | "sdt"));
        let ends_well = last.is_some_and(|l| {
            xml.is(l, "p") || (!xml.is(parent, "tc") && !xml.is(l, "tbl")) || xml.is(parent, "body")
        });
        if !holds_blocks || (ends_well && last.is_some()) {
            return Ok(());
        }
        let para = xml.fragment("<w:p/>")?;
        match last {
            Some(last) => xml.insert_after(last, para),
            None => {
                let section = xml.child(parent, "sectPr");
                match section {
                    Some(section) => xml.insert_before(section, para),
                    None => xml.append(parent, para),
                }
            }
        }
        self.name_blocks(part);
        Ok(())
    }

    pub(super) fn move_blocks(
        &mut self,
        part: &str,
        nodes: &[NodeId],
        place: &Place,
    ) -> Result<Vec<NodeId>, String> {
        if place.at.part != part {
            return Err(
                "Blocks can only move within the body, or within one header or footer.".into(),
            );
        }
        let xml = self.docx.xml(part);
        if nodes.contains(&place.at.node)
            || xml.ancestors(place.at.node).any(|a| nodes.contains(&a))
        {
            return Err("Blocks cannot move into themselves.".into());
        }
        if nodes
            .iter()
            .any(|n| xml.path(*n, &["pPr", "sectPr"]).is_some())
        {
            return Err(
                "One of these blocks ends a section. Move the blocks around it instead.".into(),
            );
        }
        let mut moved = Vec::with_capacity(nodes.len());
        let mut last: Option<NodeId> = None;
        let parents: Vec<NodeId> = nodes.iter().filter_map(|n| xml.parent(*n)).collect();
        for node in nodes {
            let node = if self.track {
                // Tracked moves are a deletion here and an insertion there.
                let xml = self.docx.xml_mut(part);
                let copy = xml.clone_subtree(*node)?;
                forget_changes(xml, copy);
                forget_marks(xml, copy, |_, _| true);
                for inner in std::iter::once(copy).chain(xml.descendants(copy)) {
                    if xml.is(inner, "p") {
                        xml.remove_attr(inner, "paraId");
                    }
                }
                copy
            } else {
                *node
            };
            let xml = self.docx.xml_mut(part);
            match last {
                Some(last) => xml.insert_after(last, node),
                None if place.before => xml.insert_before(place.at.node, node),
                None => xml.insert_after(place.at.node, node),
            }
            last = Some(node);
            moved.push(node);
        }
        if self.track {
            self.delete(part, nodes)?;
            for node in &moved {
                self.mark_new(&At {
                    part: part.to_owned(),
                    node: *node,
                })?;
            }
        }
        self.name_blocks(part);
        for parent in parents {
            if self.docx.xml(part).attached(parent) {
                self.close(part, parent)?;
            }
        }
        Ok(moved)
    }

    /// Splits the paragraph's section off: the break ends the section before it, and `page`
    /// applies to what follows.
    fn section_break(
        &mut self,
        at: &At,
        start: Option<&str>,
        page: &super::spec::PageSpec,
    ) -> Result<(), String> {
        let index = self
            .section_at(at)
            .ok_or("A section break must be in the body.")?;
        let governing = self.section_node(index)?;
        let start = match start.unwrap_or("next_page") {
            "next_page" => "nextPage",
            "continuous" => "continuous",
            "even_page" => "evenPage",
            "odd_page" => "oddPage",
            other => {
                return Err(format!(
                    "\"{other}\" is not a section start. Use next_page, continuous, even_page, or odd_page."
                ));
            }
        };
        let xml = self.docx.xml_mut(&at.part);
        let copy = xml.clone_subtree(governing)?;
        let props = xml.ensure_first(at.node, "pPr")?;
        xml.put(props, copy, PARA);
        format::put(
            xml,
            governing,
            &format!(r#"<w:type w:val="{start}"/>"#),
            SECTION,
        )?;
        // Only the first section keeps a first page of its own.
        xml.remove_all(governing, "titlePg");
        self.page_setup(governing, page)
    }

    /// Changes what is in one cell and how it looks.
    pub(super) fn format_cell(
        &mut self,
        part: &str,
        cell: NodeId,
        f: &super::spec::CellFormat,
    ) -> Result<(), String> {
        if f.fill.is_some() || f.vertical_align.is_some() || f.border.is_some() {
            let xml = self.docx.xml_mut(part);
            let props = xml.ensure_first(cell, "tcPr")?;
            if let Some(fill) = &f.fill {
                format::shade(xml, props, fill, CELL)?;
            }
            if let Some(side) = f.vertical_align.as_deref() {
                if !matches!(side, "top" | "center" | "bottom") {
                    return Err(format!(
                        "\"{side}\" is not a vertical alignment. Use top, center, or bottom."
                    ));
                }
                format::put(xml, props, &format!(r#"<w:vAlign w:val="{side}"/>"#), CELL)?;
            }
            if let Some(border) = &f.border {
                format::borders(
                    xml,
                    props,
                    "tcBorders",
                    border,
                    &["top", "left", "bottom", "right"],
                    CELL,
                )?;
            }
        }
        if f.align.is_none() && f.text_format.is_none() {
            return Ok(());
        }
        for para in paragraphs_in(self.docx.xml(part), cell) {
            if let Some(align) = f.align {
                let xml = self.docx.xml_mut(part);
                let props = xml.ensure_first(para, "pPr")?;
                format::align(xml, props, align, PARA)?;
            }
            if let Some(text) = &f.text_format {
                let at = At {
                    part: part.to_owned(),
                    node: para,
                };
                let end = self.para(&at).text.len();
                self.format_range(&at, 0, end, text)?;
            }
        }
        Ok(())
    }

    /// The table with its rows and cells as people count them.
    pub(super) fn read_table(&self, at: &At) -> crate::docs::content::Table {
        self.docx.reader(&at.part).one_table(at.node)
    }

    pub(super) fn table_room(&self, at: &At) -> f32 {
        match self.read_table(at).width {
            TableWidth::Points(w) => w,
            _ => self.room(at),
        }
    }

    pub(super) fn table_props(&mut self, at: &At) -> Result<NodeId, String> {
        let xml = self.docx.xml_mut(&at.part);
        xml.ensure_first(at.node, "tblPr")
    }

    pub(super) fn set_table_width(&mut self, at: &At, twips: i64) -> Result<(), String> {
        let props = self.table_props(at)?;
        let xml = self.docx.xml_mut(&at.part);
        format::put(
            xml,
            props,
            &format!(r#"<w:tblW w:w="{twips}" w:type="dxa"/>"#),
            TABLE,
        )
    }
}

/// Column widths from how much text each column has.
pub(super) fn natural_widths(rows: &[Vec<CellSpec>], columns: usize) -> Vec<f32> {
    let mut widths = vec![4.0f32; columns];
    for row in rows {
        let mut column = 0;
        for cell in row {
            let text = joined(&cell.runs);
            if cell.columns <= 1 && column < columns {
                let longest_line = text.lines().map(|l| l.chars().count()).max().unwrap_or(0);
                let longest_word = text
                    .split_whitespace()
                    .map(|w| w.chars().count())
                    .max()
                    .unwrap_or(0);
                // Long text wraps, so its column grows slowly past a comfortable width.
                let line = longest_line as f32;
                let wanted = if line > 28.0 {
                    28.0 + (line - 28.0).sqrt() * 3.0
                } else {
                    line
                };
                widths[column] = widths[column]
                    .max(wanted.min(60.0))
                    .max(longest_word.min(30) as f32);
            }
            column += cell.columns.max(1);
        }
    }
    for width in &mut widths {
        *width += 3.0;
    }
    widths
}

/// The paragraph itself, or the paragraphs in a table, in order.
pub fn paragraphs_in(xml: &Xml, node: NodeId) -> Vec<NodeId> {
    collect(xml, node, "p")
}

fn rows_in(xml: &Xml, node: NodeId) -> Vec<NodeId> {
    collect(xml, node, "tr")
}

/// Elements with this name, without looking inside paragraphs.
fn collect(xml: &Xml, node: NodeId, tag: &str) -> Vec<NodeId> {
    let mut out = Vec::new();
    let mut stack = vec![node];
    while let Some(node) = stack.pop() {
        if xml.is(node, tag) {
            out.push(node);
        }
        if !xml.is(node, "p") {
            stack.extend(xml.elements(node).rev());
        }
    }
    out
}

/// Whether nothing but settings and marks is in a paragraph.
pub(super) fn is_bare(xml: &Xml, para: NodeId) -> bool {
    xml.elements(para).all(|n| {
        matches!(xml.tag(n), "pPr" | "proofErr")
            || PAIRS.iter().any(|p| p.0 == xml.tag(n) || p.1 == xml.tag(n))
    })
}

/// Elements that mark the start and the end of something and share an id.
const PAIRS: [(&str, &str); 5] = [
    ("commentRangeStart", "commentRangeEnd"),
    ("bookmarkStart", "bookmarkEnd"),
    ("moveFromRangeStart", "moveFromRangeEnd"),
    ("moveToRangeStart", "moveToRangeEnd"),
    ("permStart", "permEnd"),
];

/// Marks from [`PAIRS`] whose other end is not among the nodes.
pub(super) fn unpaired(xml: &Xml, nodes: &[NodeId]) -> Vec<NodeId> {
    let mut found: Vec<(NodeId, &str, bool)> = Vec::new();
    for node in nodes {
        let tag = xml.tag(*node);
        let Some(pair) = PAIRS.iter().find(|p| p.0 == tag || p.1 == tag) else {
            continue;
        };
        let other = found.iter().position(|(n, start, open)| {
            *start == pair.0
                && *open != (tag == pair.0)
                && xml.attr(*n, "id") == xml.attr(*node, "id")
        });
        match other {
            Some(other) => {
                found.remove(other);
            }
            None => found.push((*node, pair.0, tag == pair.0)),
        }
    }
    found.into_iter().map(|f| f.0).collect()
}

/// The runs that begin, divide, and end the complex fields in some blocks.
#[derive(Default)]
pub(super) struct FieldRuns {
    /// Of fields that begin and end in these blocks.
    pub whole: Vec<NodeId>,
    /// Of fields that end after them.
    pub starts: Vec<NodeId>,
    /// Of fields that began before them.
    pub ends: Vec<NodeId>,
}

pub(super) fn field_runs(xml: &Xml, blocks: &[NodeId]) -> FieldRuns {
    let mut out = FieldRuns::default();
    let mut open: Vec<Vec<NodeId>> = Vec::new();
    for run in blocks.iter().flat_map(|b| runs_of(xml, *b)) {
        for mark in xml.elements(run) {
            let kind = xml.attr(mark, "fldCharType");
            match (xml.tag(mark), kind.as_deref()) {
                ("fldChar", Some("begin")) => open.push(vec![run]),
                ("fldChar", Some("end")) => match open.pop() {
                    Some(field) => {
                        out.whole.extend(field);
                        out.whole.push(run);
                    }
                    None => out.ends.push(run),
                },
                ("fldChar" | "instrText" | "delInstrText", _) => match open.last_mut() {
                    Some(field) => field.push(run),
                    None => out.ends.push(run),
                },
                _ => {}
            }
        }
    }
    out.starts = open.concat();
    for runs in [&mut out.whole, &mut out.starts, &mut out.ends] {
        runs.dedup();
    }
    out
}

/// Leaves only the marks of a field in a run.
fn keep_field_marks(xml: &mut Xml, run: NodeId) {
    let is_field = |n: NodeId| matches!(xml.tag(n), "fldChar" | "instrText" | "delInstrText");
    if xml.elements(run).any(is_field) {
        for child in xml.elements(run).collect::<Vec<_>>() {
            if !matches!(
                xml.tag(child),
                "rPr" | "fldChar" | "instrText" | "delInstrText"
            ) {
                xml.detach(child);
            }
        }
    }
}

/// Turns a copy with tracked changes into its final text.
pub(super) fn forget_changes(xml: &mut Xml, root: NodeId) {
    for node in xml.descendants(root) {
        if node == root || xml.parent(node).is_none() {
            continue;
        }
        let in_props = xml
            .parent(node)
            .is_some_and(|p| matches!(xml.tag(p), "rPr" | "trPr" | "pPr"));
        match xml.tag(node) {
            "del" | "moveFrom" | "rPrChange" | "pPrChange" | "tblPrChange" | "tcPrChange"
            | "trPrChange" | "moveFromRangeStart" | "moveFromRangeEnd" | "moveToRangeStart"
            | "moveToRangeEnd" => xml.detach(node),
            "ins" | "moveTo" if in_props => xml.detach(node),
            "ins" | "moveTo" => xml.unwrap(node),
            "r" => mark_run_text(xml, node, false),
            _ => {}
        }
    }
}

/// Takes the marks of comments and bookmarks that `goes` picks out of a copy.
pub(super) fn forget_marks(xml: &mut Xml, root: NodeId, goes: impl Fn(&Xml, NodeId) -> bool) {
    for node in xml.descendants(root) {
        let is_mark = matches!(
            xml.tag(node),
            "commentRangeStart"
                | "commentRangeEnd"
                | "commentReference"
                | "bookmarkStart"
                | "bookmarkEnd"
        );
        if is_mark && goes(xml, node) {
            let parent = xml.parent(node);
            xml.detach(node);
            prune(xml, root, parent);
        }
    }
}

/// The nodes of the blocks between two in the same place, in order.
pub fn between(blocks: &[Block], from: NodeId, to: NodeId) -> Option<Vec<NodeId>> {
    let nodes: Vec<NodeId> = blocks.iter().map(Block::node).collect();
    if let (Some(a), Some(b)) = (
        nodes.iter().position(|n| *n == from),
        nodes.iter().position(|n| *n == to),
    ) {
        return Some(nodes[a.min(b)..=a.max(b)].to_vec());
    }
    blocks.iter().find_map(|b| match b {
        Block::Table(t) => t
            .rows
            .iter()
            .flat_map(|r| &r.cells)
            .find_map(|c| between(&c.blocks, from, to)),
        Block::Para(_) => None,
    })
}
