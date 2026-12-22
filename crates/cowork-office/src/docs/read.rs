//! A document as text: Markdown for reading, and an annotated form with block ids for editing.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;

use crate::render::PageSelection;
use crate::render::text::OBJECT_CHAR;

use super::content::{Block, COLUMN_BREAK, PAGE_BREAK, Para, PieceKind, ShapeKind, Table};
use super::document::{Docx, Which};
use super::edit::{changes, comments};
use super::layout::{self, Cache, Options, each_para};
use super::props::{RunProps, VertAlign};
use super::styles::StyleKind;

/// Which part of a document to read, and how closely.
#[derive(Debug, Clone, Default)]
pub struct ReadOptions {
    /// A block id, or the text of a heading. A heading brings everything under it.
    pub block: Option<String>,
    /// First block, counted from 1, when `block` is not given.
    pub start: Option<usize>,
    pub count: Option<usize>,
    /// First and last page, counted from 1.
    pub pages: Option<(usize, usize)>,
    /// Shows each run's formatting, paragraph settings, and the ids of paragraphs in cells.
    pub formatting: bool,
    pub comments: bool,
    pub changes: bool,
    /// Most characters to return.
    pub limit: usize,
}

/// Text of a paragraph with stand-ins for what is not text.
fn shown_text(para: &Para, notes: &HashMap<(bool, String), usize>, marks: bool) -> String {
    let mut out = String::with_capacity(para.text.len());
    let mut objects = 0;
    for piece in &para.pieces {
        match &piece.kind {
            PieceKind::Text => out.push_str(&para.text[piece.start..piece.end]),
            PieceKind::Tab => out.push('\t'),
            PieceKind::Break => match para.text[piece.start..piece.end].chars().next() {
                Some(PAGE_BREAK) => out.push_str("[page break]"),
                Some(COLUMN_BREAK) => out.push_str("[column break]"),
                _ => out.push_str(if marks { "\u{23ce}" } else { "\n" }),
            },
            PieceKind::Object(object) => {
                objects += 1;
                let kind = match object.shapes.first().map(|s| &s.kind) {
                    Some(ShapeKind::Picture { .. }) => "picture",
                    Some(ShapeKind::Other(name)) => name,
                    _ => "drawing",
                };
                let _ = write!(out, "[{kind}");
                if marks {
                    let _ = write!(
                        out,
                        " {}#{objects}, {:.0} x {:.0} pt",
                        para.id, object.width, object.height
                    );
                }
                if !object.alt.is_empty() {
                    let _ = write!(out, ": {}", object.alt);
                }
                out.push(']');
                // Text boxes hold text that people read in place.
                for shape in &object.shapes {
                    each_para(&shape.text, &mut |p| {
                        if !p.text.trim().is_empty() {
                            let _ = write!(out, " [text box");
                            if marks {
                                let _ = write!(out, " {}", p.id);
                            }
                            let _ = write!(out, ": {}]", p.text.trim());
                        }
                    });
                }
            }
            PieceKind::Footnote(id) => {
                let _ = write!(out, "[^{}]", notes.get(&(true, id.clone())).unwrap_or(&0));
            }
            PieceKind::Endnote(id) => {
                let _ = write!(out, "[^e{}]", notes.get(&(false, id.clone())).unwrap_or(&0));
            }
            PieceKind::Math(text) => out.push_str(text),
            PieceKind::NoteMark | PieceKind::Field | PieceKind::Deleted(_) => {}
        }
    }
    out
}

fn note_numbers(blocks: &[Block]) -> HashMap<(bool, String), usize> {
    let mut out = HashMap::new();
    let (mut foot, mut end) = (0, 0);
    each_para(blocks, &mut |p| {
        for piece in &p.pieces {
            match &piece.kind {
                PieceKind::Footnote(id) => {
                    foot += 1;
                    out.insert((true, id.clone()), foot);
                }
                PieceKind::Endnote(id) => {
                    end += 1;
                    out.insert((false, id.clone()), end);
                }
                _ => {}
            }
        }
    });
    out
}

/// Notes in the order of their numbers, with their paragraphs.
fn notes_text(docx: &Docx, numbers: &HashMap<(bool, String), usize>, marks: bool) -> String {
    let mut sorted: Vec<_> = numbers.iter().collect();
    sorted.sort_by_key(|((foot, _), n)| (!*foot, **n));
    let feet = docx.notes("footnotes");
    let ends = docx.notes("endnotes");
    let mut out = String::new();
    for ((foot, id), number) in sorted {
        let Some(blocks) = (if *foot { &feet } else { &ends }).get(id) else {
            continue;
        };
        let mut lines = Vec::new();
        each_para(blocks, &mut |p| {
            let text = p.text.replace(OBJECT_CHAR, "");
            let text = text.trim();
            lines.push(if marks {
                format!("[{}] {text}", p.id)
            } else {
                text.to_owned()
            });
        });
        let _ = writeln!(
            out,
            "[^{}{number}]: {}",
            if *foot { "" } else { "e" },
            lines.join(" ")
        );
    }
    out
}

/// Markdown escapes are left out: this is for reading, not for rendering.
fn markdown(blocks: &[Block], notes: &HashMap<(bool, String), usize>, out: &mut String) {
    let mut in_list = false;
    for block in blocks {
        match block {
            Block::Para(p) => {
                let text = shown_text(p, notes, false);
                let text = text.trim_end();
                if text.trim().is_empty() {
                    continue;
                }
                let item = p.label.is_some() && p.props.outline.is_none();
                if in_list && !item {
                    out.push('\n');
                }
                in_list = item;
                if let Some(level) = p.props.outline.filter(|l| *l < 6) {
                    let _ = write!(out, "{} ", "#".repeat(level + 1));
                }
                if let Some(label) = &p.label {
                    if item {
                        out.push_str(&"  ".repeat(p.props.num_level.unwrap_or(0)));
                    }
                    let _ = write!(out, "{} ", if label.bullet { "-" } else { &label.text });
                }
                out.push_str(text);
                out.push_str(if item { "\n" } else { "\n\n" });
            }
            Block::Table(t) => {
                if in_list {
                    out.push('\n');
                    in_list = false;
                }
                for (index, row) in t.rows.iter().enumerate() {
                    let cells: Vec<String> = row
                        .cells
                        .iter()
                        .map(|c| cell_text(&c.blocks, notes, false).replace('\n', " "))
                        .collect();
                    let _ = writeln!(out, "| {} |", cells.join(" | "));
                    if index == 0 {
                        let _ = writeln!(out, "|{}", " --- |".repeat(row.cells.len().max(1)));
                    }
                }
                out.push('\n');
            }
        }
    }
}

fn cell_text(blocks: &[Block], notes: &HashMap<(bool, String), usize>, marks: bool) -> String {
    let mut parts = Vec::new();
    each_para(blocks, &mut |p| {
        let text = shown_text(p, notes, marks);
        let text = text.trim().replace('|', "\\|");
        if !text.is_empty() {
            let label = p.label.as_ref().map(|l| {
                if l.bullet {
                    "- ".to_owned()
                } else {
                    format!("{} ", l.text)
                }
            });
            parts.push(label.unwrap_or_default() + &text);
        }
    });
    parts.join(" / ")
}

/// The whole document as Markdown.
pub fn to_markdown(docx: &Docx) -> String {
    let blocks = docx.body_blocks();
    let notes = note_numbers(&blocks);
    let mut out = String::new();
    markdown(&blocks, &notes, &mut out);
    out.push_str(&notes_text(docx, &notes, false));
    out.trim_end().to_owned() + "\n"
}

fn style_name(docx: &Docx, para: &Para) -> Option<String> {
    let id = para.props.style.as_deref()?;
    let style = docx.formats.styles.get(id)?;
    (docx.formats.styles.normal.as_deref() != Some(id)).then(|| {
        // Word stores the names of built-in headings in lower case.
        match style.name.strip_prefix("heading ") {
            Some(level) => format!("Heading {level}"),
            None => style.name.clone(),
        }
    })
}

fn describe_run(run: &RunProps, base: &RunProps, link: Option<&str>) -> String {
    let mut out: Vec<String> = Vec::new();
    let flag = |out: &mut Vec<String>, name: &str, this: Option<bool>, under: Option<bool>| {
        if this.unwrap_or(false) != under.unwrap_or(false) {
            out.push(if this == Some(true) {
                name.into()
            } else {
                format!("not {name}")
            });
        }
    };
    flag(&mut out, "bold", run.bold, base.bold);
    flag(&mut out, "italic", run.italic, base.italic);
    flag(&mut out, "underline", run.underline, base.underline);
    flag(&mut out, "strike", run.strike, base.strike);
    flag(&mut out, "small caps", run.small_caps, base.small_caps);
    flag(&mut out, "all caps", run.caps, base.caps);
    if run.vert_align != base.vert_align {
        match run.vert_align {
            Some(VertAlign::Super) => out.push("superscript".into()),
            Some(VertAlign::Sub) => out.push("subscript".into()),
            _ => {}
        }
    }
    if run.font != base.font
        && let Some(font) = &run.font
    {
        out.push(format!("font {font}"));
    }
    if run.size != base.size
        && let Some(size) = run.size
    {
        out.push(format!("{size} pt"));
    }
    if run.color != base.color
        && let Some(Some(c)) = run.color
    {
        out.push(format!("color {:02X}{:02X}{:02X}", c.r, c.g, c.b));
    }
    if run.highlight.flatten().is_some() {
        out.push("highlighted".into());
    }
    if let Some(link) = link {
        out.push(format!("link {link}"));
    }
    out.join(", ")
}

fn describe_para(para: &Para) -> String {
    let p = &para.props;
    let mut out: Vec<String> = Vec::new();
    if let Some(justify) = p.justify {
        out.push(format!("align {}", justify.name()));
    }
    for (name, value) in [
        ("space before", p.before),
        ("space after", p.after),
        ("left indent", p.left),
        ("right indent", p.right),
        ("first line", p.first),
    ] {
        if let Some(value) = value.filter(|v| v.abs() > 0.01) {
            out.push(format!("{name} {value} pt"));
        }
    }
    for (name, value) in [
        ("keep with next", p.keep_next),
        ("keep together", p.keep_lines),
        ("page break before", p.page_break_before),
    ] {
        if value == Some(true) {
            out.push(name.into());
        }
    }
    let mark = &para.mark;
    if let Some(font) = &mark.font {
        out.push(format!("font {font}"));
    }
    if let Some(size) = mark.size {
        out.push(format!("{size} pt"));
    }
    out.join(", ")
}

struct Writer<'a> {
    docx: &'a Docx,
    options: &'a ReadOptions,
    notes: HashMap<(bool, String), usize>,
    comments: HashMap<String, Vec<String>>,
    changes: HashMap<String, Vec<String>>,
}

impl Writer<'_> {
    fn extras(&self, id: &str, indent: &str, out: &mut String) {
        for line in self
            .comments
            .get(id)
            .into_iter()
            .chain(self.changes.get(id))
            .flatten()
        {
            let _ = writeln!(out, "{indent}    {line}");
        }
    }

    fn para(&self, para: &Para, prefix: &str, indent: &str, out: &mut String) {
        let _ = write!(out, "{prefix}[{}]", para.id);
        if let Some(style) = style_name(self.docx, para) {
            let _ = write!(out, " <{style}>");
        }
        if let Some(label) = &para.label {
            let _ = write!(
                out,
                " {}{}",
                "  ".repeat(para.props.num_level.unwrap_or(0)),
                if label.bullet {
                    "\u{2022}"
                } else {
                    &label.text
                }
            );
        }
        let text = shown_text(para, &self.notes, true);
        let _ = writeln!(out, " {text}");
        if para.section.is_some() {
            let _ = writeln!(out, "{indent}    (a section ends here)");
        }
        if self.options.formatting {
            let look = describe_para(para);
            if !look.is_empty() {
                let _ = writeln!(out, "{indent}    paragraph: {look}");
            }
            let base = self
                .docx
                .formats
                .paragraph(
                    super::props::ParaProps {
                        style: para.props.style.clone(),
                        ..Default::default()
                    },
                    None,
                )
                .run;
            for piece in para.pieces.iter().filter(|p| p.kind == PieceKind::Text) {
                let look = describe_run(&piece.props, &base, piece.link.as_deref());
                if !look.is_empty() {
                    let from = para.text[..piece.start].chars().count();
                    let text = &para.text[piece.start..piece.end];
                    let _ = writeln!(
                        out,
                        "{indent}    {from}-{}: {look}: \"{}\"",
                        from + text.chars().count(),
                        clip(text, 60)
                    );
                }
            }
        }
        self.extras(&para.id, indent, out);
    }

    fn table(&self, table: &Table, prefix: &str, out: &mut String) {
        let columns = table.grid.len().max(
            table
                .rows
                .iter()
                .map(|r| r.cells.iter().map(|c| c.span).sum())
                .max()
                .unwrap_or(0),
        );
        let _ = write!(
            out,
            "{prefix}[{}] table, {} rows x {columns} columns",
            table.id,
            table.rows.len()
        );
        let style = table
            .style
            .as_deref()
            .and_then(|s| self.docx.formats.styles.get(s));
        if let Some(style) = style {
            let _ = write!(out, ", style \"{}\"", style.name);
        }
        if self.options.formatting {
            let widths: Vec<String> = table.grid.iter().map(|w| format!("{w:.0}")).collect();
            let _ = write!(out, ", column widths {} pt", widths.join(" "));
        }
        out.push('\n');
        for (index, row) in table.rows.iter().enumerate() {
            let _ = write!(
                out,
                "    r{}{}",
                index + 1,
                if row.header { " (header)" } else { "" }
            );
            let mut column = 0;
            for cell in &row.cells {
                while column < cell.column {
                    out.push_str(" |");
                    column += 1;
                }
                let text = if cell.rows == 0 {
                    "^".to_owned()
                } else {
                    cell_text(&cell.blocks, &self.notes, true)
                };
                let _ = write!(out, " | {text}");
                for _ in 1..cell.span {
                    out.push_str(" | <");
                }
                column += cell.span;
            }
            out.push('\n');
            if self.options.formatting {
                for cell in row.cells.iter().filter(|c| c.rows > 0) {
                    let place = format!("      r{} c{} ", index + 1, cell.column + 1);
                    for block in &cell.blocks {
                        match block {
                            Block::Para(p) => self.para(p, &place, "      ", out),
                            Block::Table(t) => self.table(t, &place, out),
                        }
                    }
                }
            } else {
                for cell in &row.cells {
                    each_para(&cell.blocks, &mut |p| self.extras(&p.id, "  ", out));
                }
            }
        }
    }

    fn block(&self, block: &Block, number: usize) -> String {
        let mut out = String::new();
        let prefix = format!("{number} ");
        match block {
            Block::Para(p) => self.para(p, &prefix, "", &mut out),
            Block::Table(t) => self.table(t, &prefix, &mut out),
        }
        out
    }
}

fn clip(text: &str, chars: usize) -> String {
    let text: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= chars {
        return text;
    }
    text.chars().take(chars).collect::<String>() + "\u{2026}"
}

fn plural(count: usize, what: &str) -> String {
    format!("{count} {what}{}", if count == 1 { "" } else { "s" })
}

/// What the document holds: headings with their ids, sections, headers, and counts.
pub fn outline(docx: &Docx) -> Result<String, String> {
    let blocks = docx.body_blocks();
    let placed = layout::lay_out(
        docx,
        Options {
            pages: PageSelection { first: 0, count: 0 },
            ..Options::default()
        },
        &mut Cache::default(),
    )?;
    let tables = blocks
        .iter()
        .filter(|b| matches!(b, Block::Table(_)))
        .count();
    let (mut words, mut pictures, mut used) = (0, 0, BTreeMap::<String, usize>::new());
    each_para(&blocks, &mut |p| {
        words += p.text.split_whitespace().count();
        pictures += p
            .pieces
            .iter()
            .filter(|x| matches!(x.kind, PieceKind::Object(_)))
            .count();
        *used
            .entry(style_name(docx, p).unwrap_or_else(|| "Normal".into()))
            .or_default() += 1;
    });
    let mut out = format!(
        "{}, {}, {}, {}, {}, {}\n",
        plural(placed.total, "page"),
        plural(blocks.len(), "block"),
        plural(words, "word"),
        plural(tables, "table"),
        plural(pictures, "picture"),
        plural(note_numbers(&blocks).len(), "note"),
    );
    let threads = comments(docx);
    let open = threads
        .iter()
        .filter(|c| c.parent.is_none() && !c.resolved)
        .count();
    let tracked = changes(docx).len();
    if !threads.is_empty() {
        let _ = writeln!(out, "{} ({open} open)", plural(threads.len(), "comment"));
    }
    if tracked > 0 {
        let _ = writeln!(out, "{}", plural(tracked, "tracked change"));
    }
    if docx.formats.settings.track_changes {
        out.push_str("Change tracking is on: edits are tracked unless track_changes is false.\n");
    }
    out.push_str("\nHeadings (block number, id, page):\n");
    let mut any = false;
    for (index, block) in blocks.iter().enumerate() {
        if let Block::Para(p) = block
            && let Some(level) = p.props.outline
            && !p.text.trim().is_empty()
        {
            any = true;
            let number = p
                .label
                .as_ref()
                .filter(|l| !l.bullet)
                .map_or("", |l| l.text.as_str());
            let page = placed.starts.get(&p.id).map_or(0, |s| s + 1);
            let _ = writeln!(
                out,
                "{}{} [{}] {number}{}{} (page {page})",
                "  ".repeat(level),
                index + 1,
                p.id,
                if number.is_empty() { "" } else { " " },
                clip(&p.text, 120)
            );
            if out.len() > 40_000 {
                out.push_str("More headings follow. Read the blocks to see them.\n");
                break;
            }
        }
    }
    if !any {
        out.push_str("none\n");
    }
    out.push_str("\nSections:\n");
    let sections = docx.sections();
    for (index, s) in sections.iter().enumerate().take(50) {
        let _ = write!(
            out,
            "{}. {:.0} x {:.0} pt, margins top {:.0} right {:.0} bottom {:.0} left {:.0}",
            index + 1,
            s.width,
            s.height,
            s.margins[0],
            s.margins[3],
            s.margins[2],
            s.margins[1]
        );
        if s.columns.len() > 1 {
            let _ = write!(out, ", {} columns", s.columns.len());
        }
        out.push('\n');
        let before = index.checked_sub(1).map(|i| &sections[i]);
        for (what, bands, old) in [
            ("header", &s.headers, before.map(|b| &b.headers)),
            ("footer", &s.footers, before.map(|b| &b.footers)),
        ] {
            for (which, part) in bands {
                if old.is_some_and(|o| o.get(which) == Some(part)) {
                    continue;
                }
                let mut lines = Vec::new();
                each_para(&docx.part_blocks(part), &mut |p| {
                    let text = shown_text(p, &HashMap::new(), true).replace('\t', " \u{2192} ");
                    if !text.trim().is_empty() {
                        lines.push(format!("[{}] {}", p.id, text.trim()));
                    }
                });
                let which = if *which == Which::Default {
                    String::new()
                } else {
                    format!("{} page ", which.name())
                };
                let _ = writeln!(
                    out,
                    "   {which}{what}: {}",
                    if lines.is_empty() {
                        "empty".into()
                    } else {
                        lines.join("; ")
                    }
                );
            }
        }
    }
    out.push_str("\nParagraph styles in use: ");
    let used: Vec<String> = used
        .iter()
        .map(|(name, n)| format!("{name} ({n})"))
        .collect();
    out.push_str(&used.join(", "));
    let tables: Vec<&str> = docx
        .formats
        .styles
        .list
        .iter()
        .filter(|s| s.kind == StyleKind::Table)
        .map(|s| s.name.as_str())
        .take(12)
        .collect();
    if !tables.is_empty() {
        let _ = write!(out, "\nTable styles: {}", tables.join(", "));
    }
    out.push('\n');
    Ok(out)
}

/// The blocks a read is about, as positions in the body.
fn pick(docx: &Docx, blocks: &[Block], options: &ReadOptions) -> Result<(usize, usize), String> {
    let total = blocks.len();
    if let Some(wanted) = options
        .block
        .as_deref()
        .map(str::trim)
        .filter(|w| !w.is_empty())
    {
        let holds = |block: &Block| {
            block.id().eq_ignore_ascii_case(wanted) || {
                let mut found = false;
                each_para(std::slice::from_ref(block), &mut |p| {
                    found |= p.id.eq_ignore_ascii_case(wanted);
                });
                found
            }
        };
        let index = blocks.iter().position(holds).or_else(|| {
            let lower = wanted.to_lowercase();
            let heading = |b: &Block| match b {
                Block::Para(p) if p.props.outline.is_some() => Some(p.text.trim().to_lowercase()),
                _ => None,
            };
            blocks
                .iter()
                .position(|b| heading(b).as_deref() == Some(&lower))
                .or_else(|| {
                    blocks
                        .iter()
                        .position(|b| heading(b).is_some_and(|h| h.contains(&lower)))
                })
        });
        let index = index.ok_or_else(|| {
            format!("There is no block or heading \"{wanted}\". Read the outline to see the headings and their ids.")
        })?;
        let level = match &blocks[index] {
            Block::Para(p) => p.props.outline,
            Block::Table(_) => None,
        };
        let end = match (options.count, level) {
            (Some(count), _) => index.saturating_add(count.max(1)).min(total),
            (None, Some(level)) => blocks[index + 1..]
                .iter()
                .position(
                    |b| matches!(b, Block::Para(p) if p.props.outline.is_some_and(|l| l <= level)),
                )
                .map_or(total, |n| index + 1 + n),
            (None, None) => index + 1,
        };
        return Ok((index, end));
    }
    if let Some((first, last)) = options.pages {
        let placed = layout::lay_out(
            docx,
            Options {
                pages: PageSelection { first: 0, count: 0 },
                ..Options::default()
            },
            &mut Cache::default(),
        )?;
        if first == 0 || first > last || first > placed.total {
            return Err(format!(
                "There is no page {first}: the document has {}.",
                plural(placed.total, "page")
            ));
        }
        let page_of = |block: &Block| {
            let mut page = None;
            each_para(std::slice::from_ref(block), &mut |p| {
                page = page.or_else(|| placed.starts.get(&p.id).copied());
            });
            page
        };
        let mut start = None;
        let mut end = 0;
        let mut page = 0;
        for (index, block) in blocks.iter().enumerate() {
            page = page_of(block).unwrap_or(page);
            // The block before can run onto the first page asked for.
            if page + 1 >= first && start.is_none() {
                start = Some(if page + 1 > first || index == 0 {
                    index.saturating_sub(1)
                } else {
                    index
                });
            }
            if page < last {
                end = index + 1;
            }
        }
        let start = start.unwrap_or(total.saturating_sub(1));
        return Ok((start, end.max(start + 1).min(total)));
    }
    let start = options.start.unwrap_or(1).max(1);
    if start > total.max(1) {
        return Err(format!(
            "There is no block {start}: the document has {}.",
            plural(total, "block")
        ));
    }
    let end = options
        .count
        .map_or(total, |c| (start - 1).saturating_add(c.max(1)).min(total));
    Ok((start - 1, end))
}

/// Blocks with their ids, for editing.
pub fn blocks(docx: &Docx, options: &ReadOptions) -> Result<String, String> {
    let all = docx.body_blocks();
    let (start, end) = pick(docx, &all, options)?;
    let mut writer = Writer {
        docx,
        options,
        notes: note_numbers(&all),
        comments: HashMap::new(),
        changes: HashMap::new(),
    };
    let threads = comments(docx);
    let tracked = changes(docx);
    if options.comments {
        for c in &threads {
            let owner = c
                .parent
                .as_ref()
                .and_then(|p| threads.iter().find(|t| t.id == *p));
            let Some(block) = c
                .block
                .clone()
                .or_else(|| owner.and_then(|o| o.block.clone()))
            else {
                continue;
            };
            let what = match &c.parent {
                Some(parent) => format!("reply {} to {parent}", c.id),
                None => format!(
                    "comment {}{}",
                    c.id,
                    if c.resolved { ", resolved" } else { "" }
                ),
            };
            let on = if c.quote.is_empty() || c.parent.is_some() {
                String::new()
            } else {
                format!(" on \"{}\"", clip(&c.quote, 80))
            };
            writer.comments.entry(block).or_default().push(format!(
                "({what} by {}{on}: {})",
                c.author,
                c.text.replace('\n', " ")
            ));
        }
    }
    if options.changes {
        for c in &tracked {
            let Some(block) = c.block.clone() else {
                continue;
            };
            let text = if c.text.is_empty() {
                String::new()
            } else {
                format!(": \"{}\"", clip(&c.text, 200))
            };
            writer.changes.entry(block).or_default().push(format!(
                "(change {}, {} by {}{text})",
                c.id, c.kind, c.author
            ));
        }
    }
    let limit = options.limit.max(1000);
    let mut out = String::new();
    let mut last = start;
    let mut cut = false;
    for (index, block) in all[start..end].iter().enumerate() {
        let text = writer.block(block, start + index + 1);
        if !out.is_empty() && out.len() + text.len() > limit {
            break;
        }
        last = start + index + 1;
        if text.len() > limit {
            let mut at = limit;
            while !text.is_char_boundary(at) {
                at -= 1;
            }
            out.push_str(&text[..at]);
            out.push('\n');
            cut = true;
            break;
        }
        out.push_str(&text);
    }
    let mut head = format!(
        "Blocks {}-{last} of {}.",
        (start + 1).min(all.len()),
        all.len()
    );
    if cut {
        let _ = write!(head, " Block {last} is too long to show in full.");
    }
    if last < end {
        let _ = write!(head, " Cut short: read on with start {}.", last + 1);
    }
    if !options.comments && !threads.is_empty() {
        let _ = write!(
            head,
            " {} not shown; pass comments: true.",
            plural(threads.len(), "comment")
        );
    }
    if !options.changes && !tracked.is_empty() {
        let _ = write!(
            head,
            " {} shown as if accepted; pass changes: true to list them.",
            plural(tracked.len(), "tracked change")
        );
    }
    let merged = out.contains(" | ^") || out.contains(" | <");
    if merged {
        head.push_str(" In tables, < belongs to the cell on its left and ^ to the cell above.");
    }
    let mut notes = String::new();
    if start == 0 && last == all.len() && !writer.notes.is_empty() {
        notes = format!("\n{}", notes_text(docx, &writer.notes, true));
    }
    Ok(format!("{head}\n{out}{notes}"))
}

/// The lines of some blocks as [`blocks`] shows them, to check an edit.
pub fn preview(docx: &Docx, ids: &[String], limit: usize) -> String {
    let all = docx.body_blocks();
    let options = ReadOptions::default();
    let writer = Writer {
        docx,
        options: &options,
        notes: note_numbers(&all),
        comments: HashMap::new(),
        changes: HashMap::new(),
    };
    let mut out = String::new();
    let mut left = 0;
    for (index, block) in all.iter().enumerate() {
        let mut wanted = ids.iter().any(|id| id == block.id());
        each_para(std::slice::from_ref(block), &mut |p| {
            wanted |= ids.contains(&p.id);
        });
        if !wanted {
            continue;
        }
        let text = writer.block(block, index + 1);
        if out.len() + text.len() > limit {
            left += 1;
        } else {
            out.push_str(&text);
        }
    }
    if left > 0 {
        let _ = writeln!(out, "{} more not shown.", plural(left, "changed block"));
    }
    out
}
