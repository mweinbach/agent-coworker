//! Edits a Word document in place.
//!
//! An [`Editor`] applies [`Op`]s to an open [`Docx`]. Anything an operation does not name stays as
//! the file has it. [`apply`] runs a list of operations on a file, all or nothing.

mod blocks;
mod clip;
mod foreign;
mod format;
mod page;
mod review;
mod rich;
#[cfg(test)]
mod rich_tests;
mod spec;
mod styles;
mod tables;
#[cfg(test)]
pub(super) mod tests;
mod text;

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use regex::RegexBuilder;

use self::blocks::{Place, between, paragraphs_in};
use self::format::PARA;
use self::styles::Numbers;
use super::content::{Para, PieceKind, table_id};
use super::document::Docx;
use super::markdown;
use super::xml::NodeId;

pub use self::clip::Copied;
pub(super) use self::review::change_kind;
pub use self::review::{Comment, Tracked, changes, comments};
pub use self::spec::{
    Align, BandSpec, BlockSpec, CellSpec, ListItem, ListKind, Op, PageSpec, ParaFormat, Run,
    TextFormat, block_images, op_images, read_ops,
};

/// The namespaces of a new part.
pub(crate) const MAIN_NS: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships""#;

/// Matches one operation replaces.
const MAX_MATCHES: usize = 20_000;

#[derive(Debug, Clone, Default)]
pub struct EditOptions {
    /// Who comments and tracked changes are from.
    pub author: String,
    /// When, such as `2026-01-31T09:30:00Z`.
    pub date: String,
    /// Makes edits as tracked changes. Follows the document's own setting when left out.
    pub track: Option<bool>,
    /// Pictures that operations name by path.
    pub pictures: HashMap<String, Arc<[u8]>>,
}

/// A paragraph or table in one part of the document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct At {
    pub part: String,
    pub node: NodeId,
}

/// What one operation did.
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    pub summary: String,
    /// Blocks that are new or changed.
    pub blocks: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Editor {
    pub docx: Docx,
    pub options: EditOptions,
    pub track: bool,
    /// Tables by every id they have had, so that later operations can use an earlier id.
    tables: HashMap<String, At>,
    next_change: u64,
    next_drawing: u64,
    contents_due: bool,
    pub notes: BTreeSet<String>,
}

pub struct Edited {
    pub bytes: Vec<u8>,
    pub outcomes: Vec<Outcome>,
    pub notes: Vec<String>,
    pub docx: Docx,
}

/// Runs operations on a file. Nothing is written when one of them fails.
pub fn apply(bytes: &[u8], ops: &[Op], options: EditOptions) -> Result<Edited, String> {
    let mut editor = Editor::new(Docx::open(bytes)?, options);
    let mut outcomes = Vec::with_capacity(ops.len());
    for (index, op) in ops.iter().enumerate() {
        let outcome = editor
            .run(op)
            .map_err(|e| format!("operations[{index}]: {e} Nothing was changed."))?;
        outcomes.push(outcome);
    }
    editor.finish()?;
    let bytes = editor.docx.save()?;
    // A file this module cannot read back must not replace a good one.
    let docx = Docx::open(&bytes)?;
    Ok(Edited {
        bytes,
        outcomes,
        notes: editor.notes.into_iter().collect(),
        docx,
    })
}

impl Editor {
    pub fn new(docx: Docx, options: EditOptions) -> Self {
        let track = options.track.unwrap_or(docx.formats.settings.track_changes);
        let highest = docx
            .parts
            .values()
            .flat_map(|p| {
                p.xml
                    .descendants(p.xml.root())
                    .into_iter()
                    .filter(|n| change_kind(&p.xml, *n).is_some())
                    .filter_map(|n| p.xml.attr(n, "id")?.parse::<u64>().ok())
                    .max()
            })
            .max()
            .unwrap_or(0);
        let mut editor = Self {
            docx,
            options,
            track,
            tables: HashMap::new(),
            next_change: highest.min(1 << 30),
            next_drawing: 0,
            contents_due: false,
            notes: BTreeSet::new(),
        };
        let parts: Vec<String> = editor.docx.parts.keys().cloned().collect();
        for part in parts {
            editor.name_tables(&part);
        }
        editor
    }

    fn name_tables(&mut self, part: &str) {
        let loaded = &self.docx.parts[part];
        let xml = &loaded.xml;
        for node in xml.descendants(xml.root()) {
            if xml.is(node, "tbl") {
                self.tables.insert(
                    table_id(xml, &loaded.ids, node),
                    At {
                        part: part.to_owned(),
                        node,
                    },
                );
            }
        }
    }

    /// Gives new paragraphs and tables in a part their ids.
    fn name_blocks(&mut self, part: &str) {
        let root = self.docx.xml(part).root();
        self.docx.name_new_paragraphs(part, root);
        self.name_tables(part);
    }

    pub fn para(&self, at: &At) -> Para {
        self.docx.reader(&at.part).one_para(at.node)
    }

    /// The block with an id.
    pub fn find(&self, id: &str) -> Result<At, String> {
        let id = id.trim();
        let upper = id.to_ascii_uppercase();
        if let Some((part, node)) = self.docx.find_paragraph(&upper) {
            return Ok(At {
                part: part.to_owned(),
                node,
            });
        }
        let table = upper.strip_prefix('T').and_then(|rest| {
            // The table that has this id now, or else the one that had it before an edit.
            let id = format!("t{rest}");
            let now = self.docx.find_paragraph(rest).and_then(|(part, node)| {
                let xml = self.docx.xml(part);
                let table = xml.ancestors(node).find(|a| self.id_of(part, *a) == id)?;
                Some(At {
                    part: part.to_owned(),
                    node: table,
                })
            });
            now.or_else(|| self.tables.get(&id).cloned())
        });
        table
            .filter(|at| self.docx.xml(&at.part).attached(at.node))
            .ok_or_else(|| {
                format!(
                    "There is no block \"{id}\". Read the document again to see the current ids."
                )
            })
    }

    pub fn find_para(&self, id: &str) -> Result<At, String> {
        let at = self.find(id)?;
        if self.docx.xml(&at.part).is(at.node, "tbl") {
            return Err(format!(
                "{id} is a table. Use set_cells for its text, or the id of a paragraph in one of its cells."
            ));
        }
        Ok(at)
    }

    fn find_table(&self, id: &str) -> Result<At, String> {
        let at = self.find(id)?;
        let xml = self.docx.xml(&at.part);
        if xml.is(at.node, "tbl") {
            return Ok(at);
        }
        // A paragraph in a cell stands for its table.
        let table = xml.ancestors(at.node).find(|a| xml.is(*a, "tbl"));
        table
            .map(|node| At {
                part: at.part.clone(),
                node,
            })
            .ok_or_else(|| format!("{id} is not a table. Table ids start with \"t\"."))
    }

    /// The id a block has now.
    pub fn id_of(&self, part: &str, node: NodeId) -> String {
        let loaded = &self.docx.parts[part];
        if loaded.xml.is(node, "tbl") {
            return table_id(&loaded.xml, &loaded.ids, node);
        }
        loaded.ids.get(&node).cloned().unwrap_or_default()
    }

    fn ids(&self, part: &str, nodes: &[NodeId]) -> Vec<String> {
        nodes
            .iter()
            .map(|n| self.id_of(part, *n))
            .filter(|id| !id.is_empty())
            .collect()
    }

    /// The blocks from `block` to `to`.
    fn span(&self, block: &str, to: Option<&str>) -> Result<(String, Vec<NodeId>), String> {
        let from = self.find(block)?;
        let Some(to) = to else {
            return Ok((from.part, vec![from.node]));
        };
        let end = self.find(to)?;
        let blocks = if from.part == self.docx.main {
            self.docx.body_blocks()
        } else {
            self.docx.part_blocks(&from.part)
        };
        let nodes = (from.part == end.part)
            .then(|| between(&blocks, from.node, end.node))
            .flatten()
            .ok_or_else(|| {
                format!("{block} and {to} are not in the same place. A range must stay within the body, one cell, or one header.")
            })?;
        Ok((from.part, nodes))
    }

    fn place(
        &mut self,
        after: Option<&str>,
        before: Option<&str>,
        at: Option<&str>,
    ) -> Result<Place, String> {
        let place = match (after, before, at) {
            (Some(id), None, None) => Place {
                at: self.find(id)?,
                before: false,
            },
            (None, Some(id), None) => Place {
                at: self.find(id)?,
                before: true,
            },
            (None, None, Some(side @ ("start" | "end"))) => {
                let main = self.docx.main.clone();
                let body = self.docx.body();
                let found = {
                    let xml = self.docx.xml(&main);
                    let mut blocks = xml
                        .elements(body)
                        .filter(|n| matches!(xml.tag(*n), "p" | "tbl" | "sdt"));
                    if side == "start" {
                        blocks.next()
                    } else {
                        blocks.next_back()
                    }
                };
                let node = match found {
                    Some(node) => node,
                    None => {
                        self.close(&main, body)?;
                        let xml = self.docx.xml(&main);
                        xml.child(body, "p").ok_or("The document has no body.")?
                    }
                };
                Place {
                    at: At { part: main, node },
                    before: side == "start",
                }
            }
            _ => {
                return Err("Say where: exactly one of \"after\" (a block id), \"before\" (a block id), or \"at\" (start or end).".into());
            }
        };
        Ok(place)
    }

    /// A byte range in a paragraph, from text to find or character offsets.
    fn locate(
        &self,
        at: &At,
        find: Option<&str>,
        start: Option<usize>,
        end: Option<usize>,
    ) -> Result<(usize, usize), String> {
        let text = self.para(at).text;
        if let Some(find) = find {
            let from = text.find(find).ok_or_else(|| {
                format!(
                    "\"{find}\" is not in block {}.",
                    self.id_of(&at.part, at.node)
                )
            })?;
            return Ok((from, from + find.len()));
        }
        let start = byte_offset(&text, start.unwrap_or(0))?;
        let end = end.map_or(Ok(text.len()), |e| byte_offset(&text, e))?;
        if start > end {
            return Err("\"start\" is after \"end\".".into());
        }
        Ok((start, end))
    }

    fn content(blocks: &[BlockSpec], text: Option<&str>) -> Result<Vec<BlockSpec>, String> {
        match (blocks.is_empty(), text) {
            (false, None) => Ok(blocks.to_vec()),
            (true, Some(text)) => Ok(markdown::blocks(text)),
            _ => Err("Pass either \"blocks\" or \"markdown\".".into()),
        }
    }

    /// Records a paragraph's settings before they change, when changes are tracked.
    fn track_format(&mut self, part: &str, para: NodeId) -> Result<(), String> {
        if !self.track {
            return Ok(());
        }
        let tag = self.change_tag("pPrChange");
        let xml = self.docx.xml_mut(part);
        let props = xml.ensure_first(para, "pPr")?;
        if xml.child(props, "pPrChange").is_some() {
            return Ok(());
        }
        let old = xml.clone_subtree(props)?;
        for tag in ["rPr", "sectPr"] {
            xml.remove_all(old, tag);
        }
        let change = xml.fragment(&tag)?;
        xml.append(change, old);
        xml.put(props, change, PARA);
        Ok(())
    }

    fn untracked(&mut self, what: &str) {
        if self.track {
            self.notes
                .insert(format!("{what} cannot be tracked and were made directly."));
        }
    }

    /// Applies one operation. On an error the document can be half changed, so callers that need
    /// all or nothing keep a copy.
    pub fn run(&mut self, op: &Op) -> Result<Outcome, String> {
        let done = |summary: String, blocks: Vec<String>| Ok(Outcome { summary, blocks });
        let one = |n: usize, what: &str| {
            if n == 1 {
                format!("1 {what}")
            } else {
                format!("{n} {what}s")
            }
        };
        match op {
            Op::Insert {
                after,
                before,
                at,
                blocks,
                markdown,
            } => {
                let specs = Self::content(blocks, markdown.as_deref())?;
                let place = self.place(after.as_deref(), before.as_deref(), at.as_deref())?;
                let nodes = self.insert(&place, &specs)?;
                done(
                    format!("inserted {}", one(nodes.len(), "block")),
                    self.ids(&place.at.part, &nodes),
                )
            }
            Op::Delete { block, to } => {
                let (part, nodes) = self.span(block, to.as_deref())?;
                self.delete(&part, &nodes)?;
                done(format!("deleted {}", one(nodes.len(), "block")), Vec::new())
            }
            Op::Move {
                block,
                to,
                after,
                before,
            } => {
                let (part, nodes) = self.span(block, to.as_deref())?;
                let place = self.place(after.as_deref(), before.as_deref(), None)?;
                let moved = self.move_blocks(&part, &nodes, &place)?;
                done(
                    format!("moved {}", one(moved.len(), "block")),
                    self.ids(&part, &moved),
                )
            }
            Op::Replace {
                block,
                to,
                blocks,
                markdown,
            } => {
                let specs = Self::content(blocks, markdown.as_deref())?;
                let (part, nodes) = self.span(block, to.as_deref())?;
                let place = Place {
                    at: At {
                        part: part.clone(),
                        node: nodes[0],
                    },
                    before: true,
                };
                let new = self.insert(&place, &specs)?;
                self.delete(&part, &nodes)?;
                done(
                    format!("replaced {} with {}", one(nodes.len(), "block"), new.len()),
                    self.ids(&part, &new),
                )
            }
            Op::SetText { block, text, runs } => {
                let at = self.find_para(block)?;
                let mut summary = "set the text".to_owned();
                match (text, runs) {
                    (Some(text), None) => {
                        let kept = self.set_text(&at, text)?;
                        if kept > 0 {
                            summary = format!(
                                "set the text; {} in it stayed",
                                one(kept, "picture, note, or break")
                            );
                        }
                    }
                    (None, Some(runs)) => self.set_runs(&at, runs)?,
                    _ => return Err("Pass either \"text\" or \"runs\".".into()),
                }
                done(summary, self.ids(&at.part, &[at.node]))
            }
            Op::ReplaceText {
                find,
                replace,
                block,
                to,
                match_case,
                whole_word,
                regex,
                expect,
            } => {
                let (count, blocks) = self.replace_text(
                    (find, replace),
                    block.as_deref(),
                    to.as_deref(),
                    (*match_case, *whole_word, *regex),
                )?;
                if let Some(expect) = expect.filter(|e| *e != count) {
                    return Err(format!(
                        "Expected {expect} matches of \"{find}\" but found {count}."
                    ));
                }
                if count == 0 {
                    return Err(format!("\"{find}\" was not found."));
                }
                done(
                    format!(
                        "replaced {}",
                        one(count, "match").replace("matchs", "matches")
                    ),
                    blocks,
                )
            }
            Op::FormatText {
                block,
                to,
                find,
                start,
                end,
                text_format: format,
            } => {
                let (part, nodes) = self.span(block, to.as_deref())?;
                let paras: Vec<NodeId> = nodes
                    .iter()
                    .flat_map(|n| paragraphs_in(self.docx.xml(&part), *n))
                    .collect();
                let mut count = 0;
                for node in &paras {
                    let at = At {
                        part: part.clone(),
                        node: *node,
                    };
                    match find {
                        Some(find) if !find.is_empty() => {
                            let text = self.para(&at).text;
                            for (from, _) in text.match_indices(find.as_str()) {
                                self.format_range(&at, from, from + find.len(), format)?;
                                count += 1;
                            }
                        }
                        _ => {
                            let (from, end) = self.locate(&at, None, *start, *end)?;
                            self.format_range(&at, from, end, format)?;
                            count += 1;
                        }
                    }
                }
                if count == 0 {
                    return Err(format!(
                        "\"{}\" was not found in {block}.",
                        find.as_deref().unwrap_or_default()
                    ));
                }
                done(
                    format!("formatted {}", one(count, "range")),
                    self.ids(&part, &paras),
                )
            }
            Op::FormatParagraph {
                block,
                to,
                paragraph_format: format,
            } => {
                let (part, nodes) = self.span(block, to.as_deref())?;
                let paras: Vec<NodeId> = nodes
                    .iter()
                    .flat_map(|n| paragraphs_in(self.docx.xml(&part), *n))
                    .collect();
                for node in &paras {
                    self.track_format(&part, *node)?;
                    self.format_node(&part, *node, format)?;
                }
                done(
                    format!("formatted {}", one(paras.len(), "paragraph")),
                    self.ids(&part, &paras),
                )
            }
            Op::SetList {
                block,
                to,
                kind,
                level,
                start,
            } => {
                let (part, nodes) = self.span(block, to.as_deref())?;
                let paras: Vec<NodeId> = nodes
                    .iter()
                    .flat_map(|n| paragraphs_in(self.docx.xml(&part), *n))
                    .collect();
                let mut list = None;
                for node in &paras {
                    let current = self
                        .para(&At {
                            part: part.clone(),
                            node: *node,
                        })
                        .props;
                    let old = current.num_level.unwrap_or(0);
                    let level = level.unwrap_or(old);
                    let numbering = &self.docx.formats.numbering;
                    // An item of such a list stays in it, with the look and count it has.
                    let own = current.num_id.filter(|id| {
                        let is = |l: usize| Some(numbering.level(*id, l)?.is_bullet());
                        start.is_none()
                            && *kind != ListKind::None
                            && is(old) == Some(*kind == ListKind::Bullet)
                            && is(level).is_some()
                    });
                    if let Some(id) = own {
                        if level != old {
                            self.track_format(&part, *node)?;
                            self.set_level(&part, *node, id, level)?;
                        }
                        continue;
                    }
                    let id = match (kind, list) {
                        (ListKind::None, _) => None,
                        (_, Some(id)) => Some(id),
                        (ListKind::Bullet, None) => Some(self.list(Numbers::Bullets)?),
                        (ListKind::Number, None) => {
                            Some(match (start, self.number_before(&part, *node)) {
                                (None, Some(id)) => id,
                                (start, _) => self.list(Numbers::From(start.unwrap_or(1)))?,
                            })
                        }
                    };
                    list = id;
                    self.track_format(&part, *node)?;
                    self.set_number(&part, *node, id.map(|id| (id, level)))?;
                }
                done(
                    format!("changed {}", one(paras.len(), "paragraph")),
                    self.ids(&part, &paras),
                )
            }
            Op::DefineStyle {
                name,
                based_on,
                next,
                text_format: text,
                paragraph_format: paragraph,
            } => {
                self.untracked("Styles");
                self.define_style(name, based_on.as_deref(), next.as_deref(), text, paragraph)?;
                done(format!("set the style \"{name}\""), Vec::new())
            }
            Op::SetCells { table, cells } => {
                let at = self.find_table(table)?;
                self.set_cells(&at, cells)?;
                done(
                    format!("set {}", one(cells.len(), "cell")),
                    self.ids(&at.part, &[at.node]),
                )
            }
            Op::InsertRows {
                table,
                after_row: after,
                rows,
                count,
            } => {
                let at = self.find_table(table)?;
                let count = self.insert_rows(&at, *after, rows, *count)?;
                done(
                    format!("added {}", one(count, "row")),
                    self.ids(&at.part, &[at.node]),
                )
            }
            Op::DeleteRows { table, row, count } => {
                let at = self.find_table(table)?;
                let count = count.unwrap_or(1);
                self.delete_rows(&at, *row, count)?;
                done(format!("deleted {}", one(count, "row")), self.left(&at))
            }
            Op::InsertColumns {
                table,
                after_column: after,
                columns,
                count,
            } => {
                self.untracked("Table columns");
                let at = self.find_table(table)?;
                let count = self.insert_columns(&at, *after, columns, *count)?;
                done(
                    format!("added {}", one(count, "column")),
                    self.ids(&at.part, &[at.node]),
                )
            }
            Op::DeleteColumns {
                table,
                column,
                count,
            } => {
                self.untracked("Table columns");
                let at = self.find_table(table)?;
                let count = count.unwrap_or(1);
                self.delete_columns(&at, *column, count)?;
                done(format!("deleted {}", one(count, "column")), self.left(&at))
            }
            Op::FormatTable {
                table,
                style,
                widths,
                align,
                header,
                banded,
                border,
            } => {
                self.untracked("Table settings");
                let at = self.find_table(table)?;
                self.format_table(
                    &at,
                    style.as_deref(),
                    widths,
                    *align,
                    *header,
                    *banded,
                    border.as_ref(),
                )?;
                done("formatted the table".into(), self.ids(&at.part, &[at.node]))
            }
            Op::FormatCells {
                table,
                row,
                column,
                row_count: rows,
                column_count: columns,
                cell_format: format,
            } => {
                let at = self.find_table(table)?;
                let count = self.format_cells(&at, [*row, *column, *rows, *columns], format)?;
                done(
                    format!("formatted {}", one(count, "cell")),
                    self.ids(&at.part, &[at.node]),
                )
            }
            Op::MergeCells {
                table,
                row,
                column,
                row_count: rows,
                column_count: columns,
            } => {
                self.untracked("Merged cells");
                let at = self.find_table(table)?;
                self.merge_cells(&at, *row, *column, *rows, *columns)?;
                done("merged cells".into(), self.ids(&at.part, &[at.node]))
            }
            Op::UnmergeCells { table, row, column } => {
                self.untracked("Merged cells");
                let at = self.find_table(table)?;
                self.unmerge_cells(&at, *row, *column)?;
                done("unmerged a cell".into(), self.ids(&at.part, &[at.node]))
            }
            Op::FormatImage {
                image,
                width,
                height,
                alt,
                path,
            } => {
                let (at, node, _) = self.find_image(image)?;
                self.untracked("Picture settings");
                self.format_image(
                    &at,
                    node,
                    (*width, *height),
                    alt.as_deref(),
                    path.as_deref(),
                )?;
                done("changed the picture".into(), self.ids(&at.part, &[at.node]))
            }
            Op::DeleteImage { image } => {
                let (at, _, (start, end)) = self.find_image(image)?;
                self.delete_range(&at, start, end)?;
                done("deleted the picture".into(), self.ids(&at.part, &[at.node]))
            }
            Op::PageSetup { section, page } => {
                self.untracked("Page settings");
                let sections = self.section_range(*section)?;
                for index in &sections {
                    let node = self.section_node(*index)?;
                    self.page_setup(node, page)?;
                }
                done(
                    format!("set up {}", one(sections.len(), "section")),
                    Vec::new(),
                )
            }
            Op::SetHeader {
                section,
                pages,
                content,
            }
            | Op::SetFooter {
                section,
                pages,
                content,
            } => {
                self.untracked("Headers and footers");
                let header = matches!(op, Op::SetHeader { .. });
                let nodes = self.set_band(header, *section, pages.as_deref(), content.as_ref())?;
                let what = if header { "header" } else { "footer" };
                let blocks = nodes
                    .iter()
                    .flat_map(|(part, node)| self.ids(part, &[*node]))
                    .collect();
                done(
                    if content.is_some() {
                        format!("set the {what}")
                    } else {
                        format!("removed the {what}")
                    },
                    blocks,
                )
            }
            Op::UpdateTableOfContents {} => {
                const LEFT: &str = "a table of figures, or one with settings that cannot be updated here, stays as it was";
                match self.count_contents() {
                    (0, 0) => Err(
                        "The document has no table of contents. Insert a table_of_contents block."
                            .into(),
                    ),
                    (0, _) => Err(format!("No table of contents was updated: {LEFT}.")),
                    (_, left) => {
                        self.contents_due = true;
                        let mut summary = "updated the table of contents".to_owned();
                        if left > 0 {
                            summary = format!("{summary}; {LEFT}");
                        }
                        done(summary, Vec::new())
                    }
                }
            }
            Op::AddComment {
                block,
                find,
                start,
                end,
                text,
            } => {
                let at = self.find_para(block)?;
                let (from, end) = self.locate(&at, find.as_deref(), *start, *end)?;
                let id = self.add_comment(&at, from, end, text)?;
                done(
                    format!("added comment {id}"),
                    self.ids(&at.part, &[at.node]),
                )
            }
            Op::ReplyComment { comment, text } => {
                let id = self.reply(comment, text)?;
                done(
                    format!("added comment {id} as a reply to {comment}"),
                    Vec::new(),
                )
            }
            Op::ResolveComment { comment, resolved } => {
                self.resolve_comment(comment, *resolved)?;
                let state = if *resolved { "resolved" } else { "reopened" };
                done(format!("{state} comment {comment}"), Vec::new())
            }
            Op::DeleteComment { comment } => {
                self.delete_comment(comment)?;
                done(format!("deleted comment {comment}"), Vec::new())
            }
            Op::AcceptChanges { changes, author } | Op::RejectChanges { changes, author } => {
                let accept = matches!(op, Op::AcceptChanges { .. });
                let count = self.settle(accept, changes, author.as_deref())?;
                let verb = if accept { "accepted" } else { "rejected" };
                done(
                    format!("{verb} {}", one(count, "tracked change")),
                    Vec::new(),
                )
            }
            Op::AddFootnote { block, find, text } => {
                let at = self.find_para(block)?;
                let (_, end) = self.locate(&at, find.as_deref(), None, None)?;
                self.add_footnote(&at, end, text)?;
                done("added a footnote".into(), self.ids(&at.part, &[at.node]))
            }
            Op::SetProperties {
                title,
                author,
                subject,
                keywords,
            } => {
                self.set_properties(&[
                    ("dc:title", title.as_deref()),
                    ("dc:creator", author.as_deref()),
                    ("dc:subject", subject.as_deref()),
                    ("cp:keywords", keywords.as_deref()),
                ])?;
                done("set document properties".into(), Vec::new())
            }
            Op::InsertText {
                block,
                offset,
                text,
                text_format: format,
            } => {
                let at = self.find_para(block)?;
                let offset = byte_offset(&self.para(&at).text, *offset)?;
                let run = Run {
                    text: text.clone(),
                    format: format.clone().unwrap_or_default(),
                };
                self.insert_runs(&at, offset, &[run])?;
                done("inserted text".into(), self.ids(&at.part, &[at.node]))
            }
            Op::DeleteText { block, start, end } => {
                let at = self.find_para(block)?;
                let (start, end) = self.locate(&at, None, Some(*start), Some(*end))?;
                self.delete_range(&at, start, end)?;
                done("deleted text".into(), self.ids(&at.part, &[at.node]))
            }
            Op::SplitBlock { block, offset } => {
                let at = self.find_para(block)?;
                let offset = byte_offset(&self.para(&at).text, *offset)?;
                let new = self.split(&at, offset)?;
                done(
                    "split the paragraph".into(),
                    self.ids(&at.part, &[at.node, new.node]),
                )
            }
            Op::JoinBlocks { block } => {
                let at = self.find_para(block)?;
                self.join(&at)?;
                done(
                    "joined the paragraphs".into(),
                    self.ids(&at.part, &[at.node]),
                )
            }
        }
    }

    /// Does work that waits until every operation has run.
    pub fn finish(&mut self) -> Result<(), String> {
        if std::mem::take(&mut self.contents_due) {
            self.fill_contents()?;
        } else if self.count_contents().0 > 0 {
            self.notes.insert(
                "The document has a table of contents. Run update_table_of_contents if headings or page breaks moved.".into(),
            );
        }
        Ok(())
    }

    fn left(&self, at: &At) -> Vec<String> {
        if self.docx.xml(&at.part).attached(at.node) {
            self.ids(&at.part, &[at.node])
        } else {
            Vec::new()
        }
    }

    /// The list of the paragraph before this one, when it is numbered.
    fn number_before(&self, part: &str, node: NodeId) -> Option<i64> {
        let xml = self.docx.xml(part);
        let parent = xml.parent(node)?;
        let index = xml.index_in_parent(node);
        let before = xml.children(parent)[..index]
            .iter()
            .copied()
            .rfind(|n| xml.is(*n, "p"))?;
        let props = self
            .para(&At {
                part: part.to_owned(),
                node: before,
            })
            .props;
        let id = props.num_id.filter(|id| *id != 0)?;
        let level = self
            .docx
            .formats
            .numbering
            .level(id, props.num_level.unwrap_or(0))?;
        (!level.is_bullet()).then_some(id)
    }

    fn replace_text(
        &mut self,
        (find, replace): (&str, &str),
        block: Option<&str>,
        to: Option<&str>,
        (match_case, whole_word, is_regex): (bool, bool, bool),
    ) -> Result<(usize, Vec<String>), String> {
        if find.is_empty() {
            return Err("\"find\" is empty.".into());
        }
        let mut pattern = if is_regex {
            find.to_owned()
        } else {
            regex::escape(find)
        };
        if whole_word {
            let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
            let left = if is_regex || word(find.chars().next()) {
                r"\b"
            } else {
                ""
            };
            let right = if is_regex || word(find.chars().next_back()) {
                r"\b"
            } else {
                ""
            };
            pattern = format!("{left}(?:{pattern}){right}");
        }
        let regex = RegexBuilder::new(&pattern)
            .case_insensitive(!match_case)
            .build()
            .map_err(|e| format!("\"find\" is not a valid regular expression: {e}"))?;
        let paras: Vec<At> = match block {
            Some(block) => {
                let (part, nodes) = self.span(block, to)?;
                nodes
                    .iter()
                    .flat_map(|n| paragraphs_in(self.docx.xml(&part), *n))
                    .map(|node| At {
                        part: part.clone(),
                        node,
                    })
                    .collect()
            }
            None => self.all_paragraphs(),
        };
        let mut count = 0;
        let mut blocks = Vec::new();
        for at in paras {
            let text = self.para(&at).text;
            let mut edits = Vec::new();
            for found in regex.captures_iter(&text) {
                let Some(whole) = found.get(0).filter(|m| !m.is_empty()) else {
                    continue;
                };
                let mut new = String::new();
                if is_regex {
                    found.expand(replace, &mut new);
                } else {
                    new.push_str(replace);
                }
                edits.push((whole.start(), whole.end(), new));
            }
            if edits.is_empty() {
                continue;
            }
            count += edits.len();
            if count > MAX_MATCHES {
                return Err(format!(
                    "\"{find}\" matches more than {MAX_MATCHES} times. Narrow it with \"block\" and \"to\"."
                ));
            }
            for (start, end, new) in edits.into_iter().rev() {
                self.replace_range(&at, start, end, &new)?;
            }
            blocks.push(self.id_of(&at.part, at.node));
        }
        Ok((count, blocks))
    }

    /// The paragraph, drawing, and byte range of a picture such as `0A1B2C3D#1`.
    fn find_image(&self, id: &str) -> Result<(At, NodeId, (usize, usize)), String> {
        let wrong = || format!("There is no picture \"{id}\". Picture ids look like 0A1B2C3D#1.");
        let (block, number) = id.trim().split_once('#').ok_or_else(wrong)?;
        let number: usize = number.parse().map_err(|_| wrong())?;
        let at = self.find_para(block)?;
        let para = self.para(&at);
        let piece = para
            .pieces
            .iter()
            .filter(|p| matches!(p.kind, PieceKind::Object(_)))
            .nth(number.checked_sub(1).ok_or_else(wrong)?)
            .ok_or_else(wrong)?;
        Ok((at, piece.node, (piece.start, piece.end)))
    }

    fn format_image(
        &mut self,
        at: &At,
        node: NodeId,
        size: (Option<f32>, Option<f32>),
        alt: Option<&str>,
        path: Option<&str>,
    ) -> Result<(), String> {
        let xml = self.docx.xml(&at.part);
        let frame = xml
            .elements(node)
            .find(|n| matches!(xml.tag(*n), "wp:inline" | "wp:anchor"))
            .ok_or("This picture is in an old format that cannot be changed here.")?;
        let extent = xml
            .child(frame, "wp:extent")
            .ok_or("This picture has no size.")?;
        let points = |name: &str| {
            xml.attr(extent, name)
                .and_then(|v| super::props::emu(&v))
                .filter(|v| *v > 0.0)
        };
        let (Some(old_width), Some(old_height)) = (points("cx"), points("cy")) else {
            return Err("This picture has no size.".into());
        };
        let mut ratio = old_height / old_width;
        let mut resize = size.0.is_some() || size.1.is_some();
        if let Some(path) = path {
            let blip = xml
                .descendants(node)
                .into_iter()
                .find(|n| xml.is(*n, "a:blip"))
                .ok_or("This drawing holds no picture to replace.")?;
            let (id, natural) = self.store_picture(&at.part, path)?;
            ratio = natural.1 / natural.0;
            resize = true;
            let xml = self.docx.xml_mut(&at.part);
            xml.set_attr(blip, "r:embed", &id);
            // An SVG version or crop belongs to the old picture.
            for child in xml.elements(blip).collect::<Vec<_>>() {
                if xml.is(child, "a:extLst") {
                    xml.detach(child);
                }
            }
            if let Some(fill) = xml.parent(blip) {
                xml.remove_all(fill, "a:srcRect");
            }
        }
        if resize {
            let (width, height) = match size {
                (Some(w), Some(h)) => (w, h),
                (Some(w), None) => (w, w * ratio),
                (None, Some(h)) => (h / ratio, h),
                (None, None) => (old_width, old_width * ratio),
            };
            if !(1.0..=1584.0).contains(&width) || !(1.0..=1584.0).contains(&height) {
                return Err("A picture's width and height must be 1 to 1584 points.".into());
            }
            let emu = |v: f32| ((v * 12_700.0).round() as i64).to_string();
            let xml = self.docx.xml_mut(&at.part);
            let inner = xml
                .descendants(node)
                .into_iter()
                .find(|n| xml.is(*n, "a:ext") && xml.attr(*n, "cx").is_some());
            for item in std::iter::once(extent).chain(inner) {
                xml.set_attr(item, "cx", &emu(width));
                xml.set_attr(item, "cy", &emu(height));
            }
        }
        if let Some(alt) = alt {
            let xml = self.docx.xml_mut(&at.part);
            let props = xml
                .child(frame, "wp:docPr")
                .ok_or("This picture has no description to set.")?;
            xml.set_attr(props, "descr", alt);
        }
        Ok(())
    }
}

/// Turns a character count into a byte offset.
fn byte_offset(text: &str, chars: usize) -> Result<usize, String> {
    text.char_indices()
        .map(|(i, _)| i)
        .chain(std::iter::once(text.len()))
        .nth(chars)
        .ok_or_else(|| {
            format!(
                "Position {chars} is past the end of the block, which has {} characters.",
                text.chars().count()
            )
        })
}
