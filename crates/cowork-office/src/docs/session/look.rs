//! What is at the caret, for the app's toolbar.

use super::{Session, Spot};
use crate::docs::content::{Block, Para, Piece, PieceKind, Table};
use crate::docs::edit::{Align, At, ListKind, TextFormat};
use crate::docs::props::Justify;
use crate::docs::styles::StyleKind;
use crate::render::Color;

/// Formatting at the caret or of the selection.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Look {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub font: Option<String>,
    pub size: Option<f32>,
    /// `None` for the automatic color.
    pub color: Option<Color>,
    pub highlight: Option<Color>,
    pub link: Option<String>,
    /// The name of the paragraph style.
    pub style: String,
    pub align: Option<Align>,
    pub list: Option<ListKind>,
}

/// A paragraph style to choose from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParagraphStyle {
    pub name: String,
    /// 0 for Heading 1.
    pub outline: Option<usize>,
}

/// The table the caret is in. Rows and columns count from 0.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableSpot {
    pub id: String,
    pub row: usize,
    pub column: usize,
    /// Columns the cell covers.
    pub span: usize,
    pub rows: usize,
    pub columns: usize,
    /// The first paragraph of every cell in reading order, and of the caret's cell.
    pub(super) cells: Vec<String>,
    pub(super) cell: String,
}

/// Styles offered first, in this order.
const COMMON: &[&str] = &[
    "Normal",
    "Title",
    "Subtitle",
    "heading 1",
    "heading 2",
    "heading 3",
    "heading 4",
    "Quote",
    "Intense Quote",
    "Caption",
    "List Paragraph",
    "No Spacing",
];

/// `format` where it says something, and `under` elsewhere.
pub(super) fn over(format: TextFormat, under: Option<TextFormat>) -> TextFormat {
    let Some(under) = under else {
        return format;
    };
    if format.clear {
        return format;
    }
    TextFormat {
        clear: under.clear,
        bold: format.bold.or(under.bold),
        italic: format.italic.or(under.italic),
        underline: format.underline.or(under.underline),
        strike: format.strike.or(under.strike),
        superscript: format.superscript.or(under.superscript),
        subscript: format.subscript.or(under.subscript),
        small_caps: format.small_caps.or(under.small_caps),
        all_caps: format.all_caps.or(under.all_caps),
        code: format.code.or(under.code),
        color: format.color.or(under.color),
        highlight: format.highlight.or(under.highlight),
        font: format.font.or(under.font),
        size: format.size.or(under.size),
        link: format.link.or(under.link),
        style: format.style.or(under.style),
    }
}

fn first_para(blocks: &[Block]) -> Option<String> {
    blocks.iter().find_map(|b| match b {
        Block::Para(p) => Some(p.id.clone()),
        Block::Table(t) => t
            .rows
            .iter()
            .flat_map(|r| &r.cells)
            .find_map(|c| first_para(&c.blocks)),
    })
}

fn holds(blocks: &[Block], id: &str) -> bool {
    blocks.iter().any(|b| match b {
        Block::Para(p) => p.id == id,
        Block::Table(t) => t
            .rows
            .iter()
            .flat_map(|r| &r.cells)
            .any(|c| holds(&c.blocks, id)),
    })
}

fn find_table(blocks: &[Block], id: &str) -> Option<TableSpot> {
    for block in blocks {
        let Block::Table(table) = block else {
            continue;
        };
        for (row, r) in table.rows.iter().enumerate() {
            for cell in &r.cells {
                if !holds(&cell.blocks, id) {
                    continue;
                }
                // The innermost table is the one being edited.
                return find_table(&cell.blocks, id)
                    .or_else(|| Some(describe(table, row, cell.column, cell.span, &cell.blocks)));
            }
        }
    }
    None
}

fn describe(table: &Table, row: usize, column: usize, span: usize, own: &[Block]) -> TableSpot {
    TableSpot {
        id: table.id.clone(),
        row,
        column,
        span,
        rows: table.rows.len(),
        columns: table
            .rows
            .iter()
            .flat_map(|r| &r.cells)
            .map(|c| c.column + c.span)
            .max()
            .unwrap_or(1),
        cells: table
            .rows
            .iter()
            .flat_map(|r| &r.cells)
            .filter(|c| c.rows > 0)
            .filter_map(|c| first_para(&c.blocks))
            .collect(),
        cell: first_para(own).unwrap_or_default(),
    }
}

pub(super) fn is_text(piece: &Piece) -> bool {
    piece.start < piece.end && matches!(piece.kind, PieceKind::Text | PieceKind::Tab)
}

impl Session {
    fn blocks(&self) -> Vec<Block> {
        let docx = self.docx();
        if self.part == docx.main {
            docx.body_blocks()
        } else {
            docx.part_blocks(&self.part)
        }
    }

    /// The table the caret is in.
    pub fn table(&self) -> Option<TableSpot> {
        find_table(&self.blocks(), &self.focus.block)
    }

    /// The first place in a cell, or in the nearest one the table still has.
    pub(super) fn cell(&self, table: &At, row: usize, column: usize) -> Option<Spot> {
        let mut reader = self.editor.docx.reader(&table.part);
        let parent = self.editor.docx.xml(&table.part).parent(table.node)?;
        let blocks = reader.blocks(parent, None);
        let table = blocks.iter().find_map(|b| match b {
            Block::Table(t) if t.node == table.node => Some(t),
            _ => None,
        })?;
        let row = table.rows.get(row.min(table.rows.len().checked_sub(1)?))?;
        let cell = row
            .cells
            .iter()
            .rfind(|c| c.column <= column)
            .or(row.cells.first())?;
        Some(Spot {
            block: first_para(&cell.blocks)?,
            offset: 0,
        })
    }

    /// The nearest place outside a table.
    pub(super) fn outside(&self, spot: &TableSpot) -> Option<Spot> {
        let last = spot.cells.last()?;
        let first = spot.cells.first()?;
        let start = |p: &std::sync::Arc<Para>, offset| Spot {
            block: p.id.clone(),
            offset,
        };
        let after = self.index.get(last)?;
        let blocks = self.blocks();
        let inside = |p: &Para| find_table(&blocks, &p.id).is_some_and(|t| t.id == spot.id);
        self.paras[*after..]
            .iter()
            .find(|p| !inside(p))
            .map(|p| start(p, 0))
            .or_else(|| {
                self.paras[..*self.index.get(first)?]
                    .last()
                    .map(|p| start(p, p.text.len()))
            })
    }

    pub fn look(&self) -> Look {
        let ranges = self.selected();
        let Some(para) = ranges.first().and_then(|r| self.para(&r.0)) else {
            return Look::default();
        };
        let mut look = Look {
            style: para
                .props
                .style
                .as_deref()
                .or(self.docx().formats.styles.normal.as_deref())
                .and_then(|id| self.docx().formats.styles.get(id))
                .map_or_else(|| "Normal".into(), |s| s.name.clone()),
            align: Some(match para.props.justify {
                Some(Justify::Center) => Align::Center,
                Some(Justify::Right) => Align::Right,
                Some(Justify::Both) => Align::Justify,
                _ => Align::Left,
            }),
            list: para.label.as_ref().map(|l| {
                if l.bullet {
                    ListKind::Bullet
                } else {
                    ListKind::Number
                }
            }),
            ..Look::default()
        };
        if self.has_selection() {
            let pieces: Vec<&Piece> = ranges
                .iter()
                .filter_map(|(id, start, end)| Some((self.para(id)?, *start, *end)))
                .flat_map(|(p, start, end)| {
                    p.pieces
                        .iter()
                        .filter(move |x| is_text(x) && x.start < end && x.end > start)
                })
                .collect();
            let all = |has: fn(&Piece) -> bool| !pieces.is_empty() && pieces.iter().all(|p| has(p));
            if let Some(first) = pieces.first() {
                look.read(first);
            }
            look.bold = all(|p| p.props.bold == Some(true));
            look.italic = all(|p| p.props.italic == Some(true));
            look.underline = all(|p| p.props.underline == Some(true));
            look.strike = all(|p| p.props.strike == Some(true));
            return look;
        }
        // Typing takes the formatting of the text before the caret.
        let at = self.focus.offset;
        let piece = para
            .pieces
            .iter()
            .filter(|p| is_text(p))
            .rfind(|p| p.start < at && at <= p.end)
            .or_else(|| para.pieces.iter().find(|p| is_text(p)));
        match piece {
            Some(piece) => look.read(piece),
            None => {
                let mark = &para.mark;
                look.bold = mark.bold == Some(true);
                look.italic = mark.italic == Some(true);
                look.underline = mark.underline == Some(true);
                look.font = mark.font.clone();
                look.size = mark.size;
                look.color = mark.color.flatten();
            }
        }
        if let Some(next) = &self.pending {
            look.bold = next.bold.unwrap_or(look.bold);
            look.italic = next.italic.unwrap_or(look.italic);
            look.underline = next.underline.unwrap_or(look.underline);
            look.strike = next.strike.unwrap_or(look.strike);
            if let Some(color) = &next.color {
                look.color = Color::from_hex(color);
            }
            if next.font.is_some() {
                look.font.clone_from(&next.font);
            }
            look.size = next.size.or(look.size);
        }
        look
    }

    /// Paragraph styles, the common ones first.
    pub fn styles(&self) -> Vec<ParagraphStyle> {
        let styles = &self.docx().formats.styles;
        let used: std::collections::HashSet<&str> = self
            .paras
            .iter()
            .filter_map(|p| p.props.style.as_deref())
            .collect();
        let rank = |name: &str| COMMON.iter().position(|c| c.eq_ignore_ascii_case(name));
        let mut found: Vec<_> = styles
            .list
            .iter()
            .filter(|s| s.kind == StyleKind::Paragraph)
            .filter(|s| rank(&s.name).is_some() || used.contains(s.id.as_str()))
            .map(|s| ParagraphStyle {
                name: s.name.clone(),
                outline: styles.heading_level(&s.id),
            })
            .collect();
        // Styles that a document leaves out are added when they are first used.
        for name in COMMON.iter().take(6) {
            if !found.iter().any(|s| s.name.eq_ignore_ascii_case(name)) {
                found.push(ParagraphStyle {
                    name: (*name).to_owned(),
                    outline: name
                        .strip_prefix("heading ")
                        .and_then(|n| n.parse::<usize>().ok())
                        .map(|n| n - 1),
                });
            }
        }
        found.sort_by_key(|s| (rank(&s.name).unwrap_or(COMMON.len()), s.name.clone()));
        found
    }
}

impl Look {
    fn read(&mut self, piece: &Piece) {
        let props = &piece.props;
        self.bold = props.bold == Some(true);
        self.italic = props.italic == Some(true);
        self.underline = props.underline == Some(true);
        self.strike = props.strike == Some(true);
        self.font.clone_from(&props.font);
        self.size = props.size;
        self.color = props.color.flatten();
        self.highlight = props.highlight.flatten();
        self.link = piece.link.as_deref().map(str::to_owned);
    }
}
