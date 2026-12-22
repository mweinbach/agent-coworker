//! Formatted text, tables, and pictures from web pages and other programs.

use std::collections::HashSet;

use cowork_office::html::{Align, Block, Cell, Inline, Kind, Look, Paragraph, Rich, Table};
use cowork_office::slides::Files;
use serde_json::{Map, Value, json};

/// The largest table that is made. The text of a longer one is pasted instead.
const MAX_ROWS: usize = 200;
const MAX_COLUMNS: usize = 50;
/// Points between two things that are pasted together.
const GAP: f32 = 16.0;
const TEXT_SIZE: f32 = 18.0;

/// The operations that put content on a slide, and the pictures they name.
pub(super) struct Content {
    pub operations: Vec<Value>,
    pub files: Files,
}

/// Fonts and sizes stay those of the deck, as do the grays that most pages use for their text.
fn color_of(look: &Look, has_fill: bool) -> Option<String> {
    let [r, g, b] = look.color?;
    let is_gray = r.max(g).max(b) - r.min(g).min(b) < 24;
    (has_fill || !is_gray).then(|| hex([r, g, b]))
}

fn hex([r, g, b]: [u8; 3]) -> String {
    format!("#{r:02X}{g:02X}{b:02X}")
}

/// The text of a paragraph as the operations take it. None when it has no text.
fn paragraph(p: &Paragraph, has_fill: bool, in_table: bool) -> Option<Value> {
    let is_heading = matches!(p.kind, Kind::Title | Kind::Heading(_));
    let mut runs = Vec::new();
    for inline in &p.inlines {
        let Inline::Text(span) = inline else { continue };
        if span.text.is_empty() {
            continue;
        }
        let look = &span.look;
        let mut run = Map::new();
        run.insert("text".into(), span.text.as_str().into());
        for (name, on) in [
            ("bold", look.bold || (is_heading && !in_table)),
            ("italic", look.italic || p.kind == Kind::Quote),
            ("underline", look.underline),
            ("strike", look.strike),
        ] {
            if on {
                run.insert(name.into(), true.into());
            }
        }
        if look.superscript || look.subscript {
            let script = if look.superscript { "super" } else { "sub" };
            run.insert("script".into(), script.into());
        }
        if look.code || p.kind == Kind::Code {
            run.insert("font".into(), "Courier New".into());
        }
        if let Some(color) = color_of(look, has_fill) {
            run.insert("color".into(), color.into());
        }
        // White is what is behind the text of most pages.
        if let Some(color) = look.highlight.filter(|c| *c != [255; 3]) {
            run.insert("highlight".into(), hex(color).into());
        }
        let is_link = |link: &&str| {
            ["http:", "https:", "mailto:", "tel:"]
                .iter()
                .any(|scheme| link.to_ascii_lowercase().starts_with(scheme))
        };
        if let Some(link) = span.link.as_deref().filter(is_link) {
            run.insert("link".into(), link.into());
        }
        runs.push(Value::Object(run));
    }
    if runs.is_empty() {
        return None;
    }
    let mut out = json!({ "runs": runs });
    if !in_table && matches!(p.kind, Kind::Title | Kind::Heading(1 | 2)) {
        out["size"] = json!(24);
    }
    if let Some(mark) = p.list {
        out["level"] = json!(usize::from(mark.level.min(8)) + 1);
        out["bullet"] = match (mark.continues, mark.ordered) {
            (true, _) => false.into(),
            (_, true) => "number".into(),
            _ => true.into(),
        };
    }
    if let Some(align) = p.align.filter(|a| *a != Align::Left) {
        out["align"] = name_of(align).into();
    }
    Some(out)
}

fn name_of(align: Align) -> &'static str {
    match align {
        Align::Left => "left",
        Align::Center => "center",
        Align::Right => "right",
        Align::Justify => "justify",
    }
}

/// The text of a cell. Tables inside it become lines.
fn cell_text(blocks: &[Block], has_fill: bool, out: &mut Vec<Value>) {
    for block in blocks {
        match block {
            Block::Paragraph(p) => out.extend(paragraph(p, has_fill, true)),
            Block::Table(table) => {
                for cell in table.rows.iter().flatten() {
                    cell_text(&cell.blocks, has_fill, out);
                }
            }
            Block::Rule => {}
        }
    }
}

fn fill_of(cell: &Cell) -> Option<[u8; 3]> {
    cell.fill.filter(|f| *f != [255; 3])
}

/// Whether the first row looks like headings: all bold, and the next one is not.
fn has_header(table: &Table) -> bool {
    let is_bold = |row: &Vec<Cell>| {
        let mut spans = row.iter().flat_map(|c| &c.blocks).flat_map(|b| match b {
            Block::Paragraph(p) => p.inlines.as_slice(),
            _ => &[],
        });
        let mut any = false;
        let all = spans.all(|inline| match inline {
            Inline::Text(span) if !span.text.trim().is_empty() => {
                any = true;
                span.look.bold
            }
            _ => true,
        });
        any && all
    };
    let mut rows = table.rows.iter();
    table.header_rows > 0
        || (rows.next().is_some_and(is_bold) && rows.next().is_some_and(|row| !is_bold(row)))
}

/// Puts things under each other, in the middle of the slide.
struct Page {
    size: (f32, f32),
    y: f32,
    content: Content,
    /// The width of the text, which lines up with a table in the same paste.
    text_width: f32,
    /// The indexes of the operations that have a place, to move them all at the end.
    placed: Vec<usize>,
}

impl Page {
    fn put(&mut self, mut op: Value, slide: &str, width: f32, height: f32) {
        op["slide"] = slide.into();
        op["x"] = json!((self.size.0 - width) / 2.0);
        op["y"] = json!(self.y);
        op["width"] = json!(width);
        self.placed.push(self.content.operations.len());
        self.content.operations.push(op);
        self.y += height + GAP;
    }

    fn put_text(&mut self, text: &mut Vec<Value>, slide: &str) {
        if text.is_empty() {
            return;
        }
        let width = self.text_width;
        // About how many lines the text takes. The box itself grows with its text.
        let lines: usize = text
            .iter()
            .map(|p| {
                let runs = p["runs"].as_array().into_iter().flatten();
                let count: usize = runs
                    .filter_map(|r| r["text"].as_str())
                    .map(|t| t.chars().count())
                    .sum();
                count / 60 + 1
            })
            .sum();
        let height = lines as f32 * TEXT_SIZE * 1.2 + 8.0;
        let op = json!({ "op": "add_text_box", "text": std::mem::take(text) });
        self.put(op, slide, width, height);
    }

    fn put_table(&mut self, table: &Table, slide: &str) -> Option<()> {
        let height = table.rows.len();
        if height > MAX_ROWS {
            return None;
        }
        let has_fills = table.rows.iter().flatten().any(|c| fill_of(c).is_some());
        let mut taken: HashSet<(usize, usize)> = HashSet::new();
        let mut rows = vec![Vec::new(); height];
        let mut merges = Vec::new();
        for (r, row) in table.rows.iter().enumerate() {
            let mut col = 0;
            for cell in row {
                while taken.contains(&(r, col)) {
                    col += 1;
                }
                let (down, across) = (cell.rows.clamp(1, height - r), cell.columns.max(1));
                if col + across > MAX_COLUMNS {
                    return None;
                }
                for r in r..r + down {
                    taken.extend((col..col + across).map(|c| (r, c)));
                }
                let fill = fill_of(cell);
                let mut text = Vec::new();
                cell_text(&cell.blocks, fill.is_some(), &mut text);
                let mut own = Map::new();
                let text = if text.is_empty() {
                    "".into()
                } else {
                    text.into()
                };
                own.insert("text".into(), text);
                if let Some(fill) = fill {
                    own.insert("fill".into(), hex(fill).into());
                }
                if let Some(align) = cell.align {
                    own.insert("align".into(), name_of(align).into());
                }
                rows[r].resize(col, Value::from(""));
                rows[r].push(Value::Object(own));
                if down > 1 || across > 1 {
                    merges.push((r + 1, col + 1, down, across));
                }
                col += across;
            }
        }
        let columns = taken.iter().map(|p| p.1 + 1).max()?;
        for row in &mut rows {
            row.resize(columns, Value::from(""));
        }
        let size = match height {
            0..=12 => 14.0,
            13..=20 => 11.0,
            _ => 9.0,
        };
        let natural: f32 = table.widths.iter().sum();
        let has_widths = table.widths.len() == columns && table.widths.iter().all(|w| *w >= 1.0);
        let width = if has_widths {
            natural.clamp(self.size.0 * 0.3, self.size.0 * 0.9)
        } else {
            self.size.0 * 0.8
        };
        let name = format!("pasted table {}", self.content.operations.len());
        let mut op = json!({
            "op": "add_table",
            "ref": name,
            "rows": rows,
            "size": size,
            "header_row": has_header(table),
        });
        if has_widths {
            let widths: Vec<f32> = table.widths.iter().map(|w| w * width / natural).collect();
            op["column_widths"] = json!(widths);
        }
        // Its own colors would not go with those of the deck's style.
        if has_fills {
            op["style"] = if table.has_borders { "grid" } else { "none" }.into();
        }
        self.put(op, slide, width, height as f32 * (size * 1.2 + 10.0));
        for (row, column, rows, columns) in merges {
            self.content.operations.push(json!({
                "op": "merge_table_cells", "slide": slide, "shape": name,
                "row": row, "column": column, "rows": rows, "columns": columns
            }));
        }
        Some(())
    }

    fn put_pictures(&mut self, p: &Paragraph, slide: &str) {
        for inline in &p.inlines {
            let Inline::Picture(picture) = inline else {
                continue;
            };
            let name = format!("Pasted picture {}", self.content.files.len() + 1);
            let share = |own: Option<f32>, page: f32| own.map(|v| v / page);
            let (w, h) = (
                share(picture.width, self.size.0),
                share(picture.height, self.size.1),
            );
            // No picture goes over the edge of the slide.
            let scale = 0.8 / w.unwrap_or(0.0).max(h.unwrap_or(0.0)).max(0.8);
            let width = picture.width.unwrap_or(self.size.0 * 0.4) * scale;
            let height = picture.height.map_or(width * 0.6, |h| h * scale);
            let mut op = json!({ "op": "add_picture", "path": name });
            if !picture.alt.trim().is_empty() {
                op["alt_text"] = picture.alt.as_str().into();
            }
            if picture.height.is_some() {
                op["height"] = json!(height);
            }
            self.content.files.insert(name, picture.bytes.to_vec());
            self.put(op, slide, width.max(1.0), height);
        }
    }
}

/// Text in one box, each table as a table, and each picture as a picture. None when a table is too
/// large, or there is nothing to put on the slide.
pub(super) fn read(rich: &Rich, slide: &str, size: (f32, f32)) -> Option<Content> {
    let has_table = rich.blocks.iter().any(|b| matches!(b, Block::Table(_)));
    let mut page = Page {
        size,
        y: 0.0,
        text_width: size.0 * if has_table { 0.8 } else { 0.6 },
        content: Content {
            operations: Vec::new(),
            files: Files::new(),
        },
        placed: Vec::new(),
    };
    let mut text = Vec::new();
    for block in &rich.blocks {
        match block {
            Block::Paragraph(p) => {
                text.extend(paragraph(p, false, false));
                if p.inlines.iter().any(|i| matches!(i, Inline::Picture(_))) {
                    page.put_text(&mut text, slide);
                    page.put_pictures(p, slide);
                }
            }
            Block::Table(table) => {
                page.put_text(&mut text, slide);
                page.put_table(table, slide)?;
            }
            Block::Rule => {}
        }
    }
    page.put_text(&mut text, slide);
    // All of it together goes in the middle, or from the top when it is long.
    let top = ((size.1 - (page.y - GAP)) / 2.0).max(size.1 * 0.05);
    for index in page.placed {
        let op = &mut page.content.operations[index];
        let y = op["y"].as_f64().unwrap_or_default() as f32;
        op["y"] = json!(y + top);
    }
    (!page.content.operations.is_empty()).then_some(page.content)
}
