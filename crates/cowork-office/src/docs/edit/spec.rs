//! The JSON form of edits and new content.

use serde::{Deserialize, Deserializer, de::Error as _};
use serde_json::{Map, Value};

/// Character formatting. Fields left out keep what is there.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct TextFormat {
    /// Removes direct formatting first.
    pub clear: bool,
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub underline: Option<bool>,
    pub strike: Option<bool>,
    pub superscript: Option<bool>,
    pub subscript: Option<bool>,
    pub small_caps: Option<bool>,
    pub all_caps: Option<bool>,
    /// Looks like program code.
    pub code: Option<bool>,
    /// `RRGGBB`, or `none`.
    pub color: Option<String>,
    /// A highlighter color name, or `none`.
    pub highlight: Option<String>,
    pub font: Option<String>,
    /// Points.
    pub size: Option<f32>,
    /// A web address, `#bookmark`, or `none`.
    pub link: Option<String>,
    /// A character style.
    pub style: Option<String>,
}

/// Text with one kind of formatting.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Run {
    pub text: String,
    pub format: TextFormat,
}

impl<'de> Deserialize<'de> for Run {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut map = match Value::deserialize(deserializer)? {
            Value::String(text) => {
                return Ok(Self {
                    text,
                    format: TextFormat::default(),
                });
            }
            Value::Object(map) => map,
            _ => return Err(D::Error::custom("a run is an object with \"text\"")),
        };
        let text = match map.remove("text") {
            Some(Value::String(text)) => text,
            _ => return Err(D::Error::custom("a run needs a \"text\" string")),
        };
        let format = TextFormat::deserialize(Value::Object(map)).map_err(D::Error::custom)?;
        Ok(Self { text, format })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Align {
    Left,
    Center,
    Right,
    Justify,
}

impl Align {
    pub fn value(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Center => "center",
            Self::Right => "right",
            Self::Justify => "both",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BorderSpec {
    /// Any of top, bottom, left, right; for tables also inside_h and inside_v. All when empty.
    #[serde(default)]
    pub sides: Vec<String>,
    /// single, double, dashed, dotted, thick, or none.
    #[serde(default)]
    pub style: Option<String>,
    #[serde(default)]
    pub color: Option<String>,
    /// Points.
    #[serde(default)]
    pub width: Option<f32>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TabSpec {
    pub position: f32,
    /// left, center, right, or decimal.
    #[serde(default)]
    pub align: Option<String>,
    /// dot, hyphen, or underscore.
    #[serde(default)]
    pub leader: Option<String>,
}

/// Paragraph formatting in points. Fields left out keep what is there.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ParaFormat {
    pub clear: bool,
    pub style: Option<String>,
    pub align: Option<Align>,
    pub space_before: Option<f32>,
    pub space_after: Option<f32>,
    /// A multiple, such as 1.15.
    pub line_spacing: Option<f32>,
    pub indent_left: Option<f32>,
    pub indent_right: Option<f32>,
    /// Negative for a hanging indent.
    pub first_line: Option<f32>,
    pub keep_with_next: Option<bool>,
    pub keep_together: Option<bool>,
    pub page_break_before: Option<bool>,
    pub right_to_left: Option<bool>,
    /// `RRGGBB`, or `none`.
    pub shading: Option<String>,
    pub border: Option<BorderSpec>,
    pub tabs: Option<Vec<TabSpec>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ListKind {
    Bullet,
    Number,
    None,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ListItem {
    pub runs: Vec<Run>,
    pub level: usize,
}

impl<'de> Deserialize<'de> for ListItem {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Full {
            #[serde(default)]
            text: Option<String>,
            #[serde(default)]
            runs: Vec<Run>,
            #[serde(default)]
            level: usize,
        }
        match Value::deserialize(deserializer)? {
            Value::String(text) => Ok(Self {
                runs: plain(text),
                level: 0,
            }),
            other => {
                let full = Full::deserialize(other).map_err(D::Error::custom)?;
                Ok(Self {
                    runs: text_or_runs(full.text, full.runs),
                    level: full.level,
                })
            }
        }
    }
}

/// The contents and look of a table cell.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CellSpec {
    pub runs: Vec<Run>,
    pub format: CellFormat,
    pub columns: usize,
    pub rows: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct CellFormat {
    /// `RRGGBB`, or `none`.
    pub fill: Option<String>,
    pub align: Option<Align>,
    /// top, center, or bottom.
    pub vertical_align: Option<String>,
    pub border: Option<BorderSpec>,
    pub text_format: Option<TextFormat>,
}

impl<'de> Deserialize<'de> for CellSpec {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut map: Map<String, Value> = match Value::deserialize(deserializer)? {
            Value::String(text) => {
                return Ok(Self {
                    runs: plain(text),
                    ..Self::default()
                });
            }
            Value::Number(n) => {
                return Ok(Self {
                    runs: plain(n.to_string()),
                    ..Self::default()
                });
            }
            Value::Null => return Ok(Self::default()),
            Value::Object(map) => map,
            _ => return Err(D::Error::custom("a cell is a string or an object")),
        };
        let mut span = |key: &str| {
            map.remove(key)
                .and_then(|v| v.as_u64())
                .map_or(1, |v| v.clamp(1, 512) as usize)
        };
        let (columns, rows) = (span("column_span"), span("row_span"));
        let text = match map.remove("text") {
            Some(Value::String(text)) => Some(text),
            Some(Value::Number(n)) => Some(n.to_string()),
            None | Some(Value::Null) => None,
            Some(_) => return Err(D::Error::custom("a cell's \"text\" is a string")),
        };
        let runs = match map.remove("runs") {
            Some(runs) => Vec::<Run>::deserialize(runs).map_err(D::Error::custom)?,
            None => Vec::new(),
        };
        Ok(Self {
            runs: text_or_runs(text, runs),
            format: CellFormat::deserialize(Value::Object(map)).map_err(D::Error::custom)?,
            columns,
            rows,
        })
    }
}

/// New content.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum BlockSpec {
    Paragraph {
        #[serde(default)]
        text: Option<String>,
        #[serde(default)]
        runs: Vec<Run>,
        #[serde(default)]
        style: Option<String>,
        #[serde(default)]
        paragraph_format: ParaFormat,
    },
    Heading {
        #[serde(default)]
        text: Option<String>,
        #[serde(default)]
        runs: Vec<Run>,
        level: usize,
    },
    List {
        #[serde(default)]
        ordered: bool,
        items: Vec<ListItem>,
        #[serde(default)]
        start: Option<i64>,
    },
    Table {
        rows: Vec<Vec<CellSpec>>,
        /// The first row repeats on every page and gets the style's heading look.
        #[serde(default = "yes")]
        header: bool,
        /// Relative column widths.
        #[serde(default)]
        widths: Vec<f32>,
        /// Alignment of each column.
        #[serde(default)]
        column_align: Vec<Align>,
        #[serde(default)]
        style: Option<String>,
        #[serde(default)]
        caption: Option<String>,
    },
    Image {
        path: String,
        #[serde(default)]
        width: Option<f32>,
        #[serde(default)]
        height: Option<f32>,
        #[serde(default)]
        alt: Option<String>,
        #[serde(default)]
        align: Option<Align>,
        #[serde(default)]
        caption: Option<String>,
    },
    Quote {
        #[serde(default)]
        text: Option<String>,
        #[serde(default)]
        runs: Vec<Run>,
    },
    Code {
        text: String,
    },
    /// A shaded box for a key point.
    Callout {
        #[serde(default)]
        text: Option<String>,
        #[serde(default)]
        runs: Vec<Run>,
        #[serde(default)]
        title: Option<String>,
    },
    Divider {},
    PageBreak {},
    SectionBreak {
        /// next_page, continuous, odd_page, or even_page.
        #[serde(default)]
        begins: Option<String>,
        #[serde(default)]
        page: PageSpec,
    },
    TableOfContents {
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        levels: Option<usize>,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct PageSpec {
    /// letter, legal, tabloid, a3, a4, or a5.
    pub size: Option<String>,
    pub width: Option<f32>,
    pub height: Option<f32>,
    /// portrait or landscape.
    pub orientation: Option<String>,
    pub margin_top: Option<f32>,
    pub margin_bottom: Option<f32>,
    pub margin_left: Option<f32>,
    pub margin_right: Option<f32>,
    pub columns: Option<usize>,
    pub column_gap: Option<f32>,
    pub first_page_number: Option<i64>,
}

/// The text of a header or footer.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct BandSpec {
    pub left: Option<String>,
    pub center: Option<String>,
    pub right: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CellText {
    pub row: usize,
    pub column: usize,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub runs: Vec<Run>,
}

/// One edit. Rows, columns, sections, and character offsets count from 1, 1, 1, and 0.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Op {
    Insert {
        #[serde(default)]
        after: Option<String>,
        #[serde(default)]
        before: Option<String>,
        /// start or end.
        #[serde(default)]
        at: Option<String>,
        #[serde(default)]
        blocks: Vec<BlockSpec>,
        #[serde(default)]
        markdown: Option<String>,
    },
    Delete {
        block: String,
        #[serde(default)]
        to: Option<String>,
    },
    Move {
        block: String,
        #[serde(default)]
        to: Option<String>,
        #[serde(default)]
        after: Option<String>,
        #[serde(default)]
        before: Option<String>,
    },
    Replace {
        block: String,
        #[serde(default)]
        to: Option<String>,
        #[serde(default)]
        blocks: Vec<BlockSpec>,
        #[serde(default)]
        markdown: Option<String>,
    },
    SetText {
        block: String,
        #[serde(default)]
        text: Option<String>,
        #[serde(default)]
        runs: Option<Vec<Run>>,
    },
    ReplaceText {
        find: String,
        replace: String,
        #[serde(default)]
        block: Option<String>,
        #[serde(default)]
        to: Option<String>,
        #[serde(default)]
        match_case: bool,
        #[serde(default)]
        whole_word: bool,
        #[serde(default)]
        regex: bool,
        /// Fails when the number of matches differs.
        #[serde(default)]
        expect: Option<usize>,
    },
    FormatText {
        block: String,
        #[serde(default)]
        to: Option<String>,
        #[serde(default)]
        find: Option<String>,
        #[serde(default)]
        start: Option<usize>,
        #[serde(default)]
        end: Option<usize>,
        text_format: TextFormat,
    },
    FormatParagraph {
        block: String,
        #[serde(default)]
        to: Option<String>,
        paragraph_format: ParaFormat,
    },
    SetList {
        block: String,
        #[serde(default)]
        to: Option<String>,
        kind: ListKind,
        #[serde(default)]
        level: Option<usize>,
        /// Starts counting again from this number.
        #[serde(default)]
        start: Option<i64>,
    },
    DefineStyle {
        name: String,
        #[serde(default)]
        based_on: Option<String>,
        #[serde(default)]
        next: Option<String>,
        #[serde(default)]
        text_format: TextFormat,
        #[serde(default)]
        paragraph_format: ParaFormat,
    },
    SetCells {
        table: String,
        cells: Vec<CellText>,
    },
    InsertRows {
        table: String,
        /// The new rows go below this row; 0 puts them first.
        after_row: usize,
        #[serde(default)]
        rows: Vec<Vec<CellSpec>>,
        #[serde(default)]
        count: Option<usize>,
    },
    DeleteRows {
        table: String,
        row: usize,
        #[serde(default)]
        count: Option<usize>,
    },
    InsertColumns {
        table: String,
        after_column: usize,
        /// One list of cells per new column, top to bottom.
        #[serde(default)]
        columns: Vec<Vec<CellSpec>>,
        #[serde(default)]
        count: Option<usize>,
    },
    DeleteColumns {
        table: String,
        column: usize,
        #[serde(default)]
        count: Option<usize>,
    },
    FormatTable {
        table: String,
        #[serde(default)]
        style: Option<String>,
        #[serde(default)]
        widths: Vec<f32>,
        #[serde(default)]
        align: Option<Align>,
        #[serde(default)]
        header: Option<bool>,
        #[serde(default)]
        banded: Option<bool>,
        #[serde(default)]
        border: Option<BorderSpec>,
    },
    FormatCells {
        table: String,
        #[serde(default)]
        row: Option<usize>,
        #[serde(default)]
        column: Option<usize>,
        #[serde(default)]
        row_count: Option<usize>,
        #[serde(default)]
        column_count: Option<usize>,
        cell_format: CellFormat,
    },
    MergeCells {
        table: String,
        row: usize,
        column: usize,
        row_count: usize,
        column_count: usize,
    },
    UnmergeCells {
        table: String,
        row: usize,
        column: usize,
    },
    FormatImage {
        image: String,
        #[serde(default)]
        width: Option<f32>,
        #[serde(default)]
        height: Option<f32>,
        #[serde(default)]
        alt: Option<String>,
        /// Replaces the picture and keeps its place and width.
        #[serde(default)]
        path: Option<String>,
    },
    DeleteImage {
        image: String,
    },
    PageSetup {
        #[serde(default)]
        section: Option<usize>,
        page: PageSpec,
    },
    SetHeader {
        #[serde(default)]
        section: Option<usize>,
        /// default, first, or even.
        #[serde(default)]
        pages: Option<String>,
        /// Left out to remove the header.
        #[serde(default)]
        content: Option<BandSpec>,
    },
    SetFooter {
        #[serde(default)]
        section: Option<usize>,
        #[serde(default)]
        pages: Option<String>,
        #[serde(default)]
        content: Option<BandSpec>,
    },
    UpdateTableOfContents {},
    AddComment {
        block: String,
        #[serde(default)]
        find: Option<String>,
        #[serde(default)]
        start: Option<usize>,
        #[serde(default)]
        end: Option<usize>,
        text: String,
    },
    ReplyComment {
        comment: String,
        text: String,
    },
    ResolveComment {
        comment: String,
        #[serde(default = "yes")]
        resolved: bool,
    },
    DeleteComment {
        comment: String,
    },
    AcceptChanges {
        #[serde(default)]
        changes: Vec<String>,
        #[serde(default)]
        author: Option<String>,
    },
    RejectChanges {
        #[serde(default)]
        changes: Vec<String>,
        #[serde(default)]
        author: Option<String>,
    },
    AddFootnote {
        block: String,
        /// The mark goes after this text, or at the end.
        #[serde(default)]
        find: Option<String>,
        text: String,
    },
    SetProperties {
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        author: Option<String>,
        #[serde(default)]
        subject: Option<String>,
        #[serde(default)]
        keywords: Option<String>,
    },
    /// Typing. Offsets are characters in the block's text.
    InsertText {
        block: String,
        offset: usize,
        text: String,
        #[serde(default)]
        text_format: Option<TextFormat>,
    },
    DeleteText {
        block: String,
        start: usize,
        end: usize,
    },
    /// Enter.
    SplitBlock {
        block: String,
        offset: usize,
    },
    /// Backspace at the start of the next block.
    JoinBlocks {
        block: String,
    },
}

fn yes() -> bool {
    true
}

pub fn plain(text: String) -> Vec<Run> {
    if text.is_empty() {
        return Vec::new();
    }
    vec![Run {
        text,
        format: TextFormat::default(),
    }]
}

pub fn text_or_runs(text: Option<String>, runs: Vec<Run>) -> Vec<Run> {
    match text {
        Some(text) if runs.is_empty() => plain(text),
        _ => runs,
    }
}

/// Reads operations, naming the one that is wrong.
pub fn read_ops(value: &Value) -> Result<Vec<Op>, String> {
    let list = value
        .as_array()
        .ok_or("\"operations\" must be an array of objects.")?;
    if list.is_empty() {
        return Err("\"operations\" is empty.".into());
    }
    list.iter()
        .enumerate()
        .map(|(index, item)| {
            Op::deserialize(item).map_err(|e| {
                let name = item.get("op").and_then(Value::as_str).unwrap_or("no op");
                format!("operations[{index}] ({name}): {e}")
            })
        })
        .collect()
}

/// Paths of the pictures that operations need.
pub fn op_images(ops: &[Op]) -> Vec<String> {
    let mut out = Vec::new();
    for op in ops {
        match op {
            Op::Insert { blocks, .. } | Op::Replace { blocks, .. } => {
                out.extend(block_images(blocks));
            }
            Op::FormatImage {
                path: Some(path), ..
            } => out.push(path.clone()),
            _ => {}
        }
        if let Op::Insert {
            markdown: Some(text),
            ..
        }
        | Op::Replace {
            markdown: Some(text),
            ..
        } = op
        {
            out.extend(block_images(&crate::docs::markdown::blocks(text)));
        }
    }
    out
}

pub fn block_images(blocks: &[BlockSpec]) -> Vec<String> {
    blocks
        .iter()
        .filter_map(|b| match b {
            BlockSpec::Image { path, .. } => Some(path.clone()),
            _ => None,
        })
        .collect()
}
