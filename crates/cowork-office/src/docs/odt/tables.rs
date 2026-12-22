//! Tables.

use super::super::wml::{Border, Cell, Edges, Paint, Row, Shade};
use super::reader::Reader;
use super::styles::Attributes;
use super::values::{Node, attr, border, count, elements, paint, twips};

const MAX_COLUMNS: usize = 200;
const MAX_ROWS: usize = 100_000;
/// The width of a table that says none.
const USUAL_WIDTH: i32 = 9000;
/// Word leaves more room than this between text and border.
const USUAL_PADDING: i32 = 0;

/// What covers a column in the rows below a tall cell.
#[derive(Clone, Default)]
struct Cover {
    rows: usize,
    look: Cell,
}

/// Collects columns and rows, which can be in groups. Rows come with whether they repeat on each
/// page.
fn collect<'a>(
    node: Node<'a>,
    is_header: bool,
    depth: usize,
    columns: &mut Vec<Node<'a>>,
    rows: &mut Vec<(Node<'a>, bool)>,
) {
    if depth > 10 {
        return;
    }
    for part in elements(node) {
        match part.tag_name().name() {
            "table-column" => {
                let times = count(part, "number-columns-repeated", MAX_COLUMNS);
                let room = MAX_COLUMNS - columns.len();
                columns.extend(std::iter::repeat_n(part, times.min(room)));
            }
            "table-row" => {
                let times = count(part, "number-rows-repeated", MAX_ROWS);
                let room = MAX_ROWS - rows.len();
                rows.extend(std::iter::repeat_n((part, is_header), times.min(room)));
            }
            "table-header-rows" => collect(part, true, depth + 1, columns, rows),
            _ => collect(part, is_header, depth + 1, columns, rows),
        }
    }
}

/// How a cell looks, from the attributes of its style.
fn cell_look(own: &Attributes<'_>, below: Option<Shade>) -> Cell {
    let get = |name: &str| own.get(name).copied();
    let edge = |side: &str| {
        let line = get(&format!("border-{side}")).or_else(|| get("border"));
        line.map(border).filter(|b| *b != Border::NONE)
    };
    let padding = |side: &str| {
        let own = get(&format!("padding-{side}")).or_else(|| get("padding"));
        Some(own.and_then(twips).unwrap_or(USUAL_PADDING))
    };
    let shade = get("background-color")
        .map(paint)
        .filter(|c| *c != Paint::Auto);
    Cell {
        borders: Edges {
            top: edge("top"),
            left: edge("left"),
            bottom: edge("bottom"),
            right: edge("right"),
            ..Edges::default()
        },
        shade: shade.map(Shade::solid).or(below),
        align: match get("vertical-align") {
            Some("middle") => Some("center"),
            Some("bottom") => Some("bottom"),
            _ => None,
        },
        flow: match get("writing-mode") {
            Some("tb-rl" | "tb") => Some("tbRl"),
            Some("bt-lr") => Some("btLr"),
            _ => None,
        },
        margins: ["top", "left", "bottom", "right"].map(padding),
        no_wrap: get("wrap-option") == Some("no-wrap"),
        ..Cell::default()
    }
}

impl<'a> Reader<'a, '_> {
    /// The width of each column. They fill the width of the table, whatever they say.
    fn widths(&self, columns: &[Node<'a>], table: &Attributes<'a>) -> Vec<i32> {
        let mut out: Vec<i64> = Vec::new();
        for column in columns {
            let own =
                self.styles
                    .attributes(self.scope, "table-column", attr(*column, "style-name"));
            let width = own.get("column-width").and_then(|w| twips(w));
            let share = own.get("rel-column-width");
            let share = share.and_then(|w| w.trim_end_matches('*').parse::<i64>().ok());
            out.push(
                width
                    .map(i64::from)
                    .or(share)
                    .unwrap_or(1)
                    .clamp(1, 1_000_000),
            );
        }
        let sum = out.iter().sum::<i64>().max(1);
        let is_sized = |c: &Node<'a>| {
            let name = attr(*c, "style-name");
            let own = self.styles.attributes(self.scope, "table-column", name);
            own.contains_key("column-width")
        };
        let own = table.get("width").and_then(|w| twips(w)).filter(|w| *w > 0);
        let whole = match own {
            Some(width) => width,
            None if columns.iter().all(is_sized) => sum.min(31_680) as i32,
            None => USUAL_WIDTH,
        };
        // A table in a cell is not wider than that.
        let whole = i64::from(self.room.map_or(whole, |room| whole.min(room)));
        out.iter().map(|w| (w * whole / sum) as i32).collect()
    }

    pub(super) fn table(&mut self, node: Node<'a>, nesting: usize) {
        let look = self
            .styles
            .attributes(self.scope, "table", attr(node, "style-name"));
        let (mut columns, mut rows) = (Vec::new(), Vec::new());
        collect(node, false, 0, &mut columns, &mut rows);
        let widths = self.widths(&columns, &look);
        if look.get("break-before") == Some(&"page") {
            self.break_page = self.begins_page(node);
        }
        let shade = look.get("background-color").map(|c| paint(c));
        let shade = shade.filter(|c| *c != Paint::Auto).map(Shade::solid);
        let align = match look.get("align").copied() {
            Some("center") => Some("center"),
            Some("right") => Some("right"),
            _ => None,
        };
        let left = look.get("margin-left").and_then(|m| twips(m)).unwrap_or(0);
        let room = self.room;
        self.depth += 1;
        let mut covers = vec![Cover::default(); MAX_COLUMNS];
        for (row, is_header) in rows {
            if self.is_full {
                break;
            }
            let own = self
                .styles
                .attributes(self.scope, "table-row", attr(row, "style-name"));
            let length = |name: &str| own.get(name).and_then(|h| twips(h)).filter(|h| *h > 0);
            let mut out = Row {
                left,
                height: length("row-height")
                    .map(|h| (h, true))
                    .or_else(|| length("min-row-height").map(|h| (h, false))),
                header: is_header,
                cant_split: own.get("keep-together") == Some(&"always"),
                ..Row::default()
            };
            out.table.align = align;
            out.table.rtl = look
                .get("writing-mode")
                .is_some_and(|m| m.starts_with("rl"));
            self.cells(row, &widths, shade, &mut covers, &mut out, nesting);
            self.story.end_row(self.depth, out);
            self.check_size();
        }
        self.depth -= 1;
        self.room = room;
        self.break_page = false;
        self.ends_with_text = false;
        self.end_table(node);
    }

    fn cells(
        &mut self,
        row: Node<'a>,
        widths: &[i32],
        shade: Option<Shade>,
        covers: &mut [Cover],
        out: &mut Row,
        nesting: usize,
    ) {
        // The columns to the right that the last cell covers.
        let mut across = Cover::default();
        let width = |at: usize| widths.get(at).copied().unwrap_or(1000);
        for node in elements(row) {
            let is_covered = match node.tag_name().name() {
                "table-cell" => false,
                "covered-table-cell" => true,
                _ => continue,
            };
            for _ in 0..count(node, "number-columns-repeated", MAX_COLUMNS) {
                // Not every program writes the cells that are covered.
                while !is_covered && out.cells.len() < MAX_COLUMNS {
                    let at = out.cells.len();
                    if across.rows == 0 && covers[at].rows == 0 {
                        break;
                    }
                    self.covered(&mut across, &mut covers[at], width(at), out);
                }
                let at = out.cells.len();
                if at >= MAX_COLUMNS || self.is_full {
                    return;
                }
                if is_covered {
                    self.covered(&mut across, &mut covers[at], width(at), out);
                    continue;
                }
                let columns = count(node, "number-columns-spanned", MAX_COLUMNS - at);
                let rows = count(node, "number-rows-spanned", MAX_ROWS);
                let name = attr(node, "style-name");
                let own = self.styles.attributes(self.scope, "table-cell", name);
                let look = Cell {
                    width: width(at),
                    merged_down: (rows > 1).then_some(true),
                    ..cell_look(&own, shade)
                };
                for (index, cover) in covers[at..at + columns].iter_mut().enumerate() {
                    let look = Cell {
                        merged_left: index > 0,
                        merged_down: Some(false),
                        ..look.clone()
                    };
                    *cover = Cover {
                        rows: rows - 1,
                        look,
                    };
                }
                across = Cover {
                    rows: columns - 1,
                    look: Cell {
                        merged_left: true,
                        ..look.clone()
                    },
                };
                let whole: i32 = (at..at + columns).map(width).sum();
                let space: i32 = [1, 3].map(|s| look.margins[s].unwrap_or(0)).iter().sum();
                self.room = Some((whole - space).max(200));
                out.cells.push(look);
                self.ends_with_text = false;
                self.blocks(node, nesting + 1);
                self.end_cell();
            }
        }
        // Rows can end before the cells that are covered do.
        while out.cells.len() < widths.len().min(MAX_COLUMNS) {
            let at = out.cells.len();
            if across.rows == 0 && covers[at].rows == 0 {
                break;
            }
            self.covered(&mut across, &mut covers[at], width(at), out);
        }
    }

    /// A cell that another one covers.
    fn covered(&mut self, across: &mut Cover, above: &mut Cover, width: i32, out: &mut Row) {
        let look = if across.rows > 0 {
            across.rows -= 1;
            across.look.clone()
        } else if above.rows > 0 {
            above.rows -= 1;
            above.look.clone()
        } else {
            Cell::default()
        };
        out.cells.push(Cell { width, ..look });
        self.ends_with_text = false;
        self.end_cell();
    }

    fn end_cell(&mut self) {
        // The last thing in a cell has to be a paragraph.
        if !self.ends_with_text || !self.waiting.is_empty() {
            self.empty_para(None);
        }
        self.story.end_cell(self.depth);
    }
}
