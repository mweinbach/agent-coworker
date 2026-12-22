//! One table of the file while it is read, and what becomes of it.

use std::collections::{HashMap, HashSet};

use super::Reader;
use super::grid::Grid;
use super::values::{points, repeat};
use crate::sheets::model::{Area, MAX_COLS};
use crate::sheets::older::book::{Sheet, SheetKind};
use crate::sheets::older::looks::{Color, Tone};
use crate::sheets::older::notes::Note;
use crate::sheets::older::settings::{Settings, column};
use crate::sheets::xml::Element;

/// Outline levels that Excel has.
pub const MAX_LEVEL: usize = 7;
/// Ranges that one rule or list may have.
const MAX_AREAS: usize = 20_000;

/// The cells that share something, joined into as few ranges as it takes.
#[derive(Default)]
pub struct Spread {
    areas: Vec<Area>,
}

impl Spread {
    pub fn add(&mut self, area: Area) {
        // Rows come from the top, so only the last few ranges can go on.
        let start = self.areas.len().saturating_sub(16);
        let above = self.areas[start..]
            .iter_mut()
            .find(|a| (a.left, a.right) == (area.left, area.right) && a.bottom + 1 == area.top);
        if let Some(above) = above {
            above.bottom = area.bottom;
        } else if self.areas.len() < MAX_AREAS {
            self.areas.push(area);
        }
    }

    pub fn into_areas(self) -> Vec<Area> {
        self.areas
    }
}

/// Groups of rows or columns that can be folded.
#[derive(Default)]
pub struct Groups {
    /// Whether each open group is folded.
    open: Vec<bool>,
    /// Whether the next row or column has to show that the group before it is folded.
    pub is_folded: bool,
    pub deepest: usize,
}

impl Groups {
    pub fn start(&mut self, e: &Element) {
        self.open.push(!e.flag("table:display", true));
        self.deepest = self.deepest.max(self.level());
    }

    pub fn end(&mut self) {
        self.is_folded |= self.open.pop().unwrap_or(false);
    }

    pub fn level(&self) -> usize {
        self.open.len().min(MAX_LEVEL)
    }
}

pub struct Table {
    pub name: String,
    pub place: usize,
    pub sheet: Sheet,
    pub settings: Settings,
    pub style: Option<String>,
    pub tag: Element,
    pub next_row: u32,
    pub next_col: u32,
    /// The look of each column.
    pub columns: Vec<u32>,
    /// The first of the last columns that look the same, with their look.
    pub last_columns: (u32, u32),
    pub row_groups: Groups,
    pub column_groups: Groups,
    /// The rows and columns that are on every page.
    pub header_rows: Option<(u32, u32)>,
    pub header_columns: Option<(u32, u32)>,
    pub grid: Grid,
    /// Joined cells that later rows are part of, with their look.
    pub covers: Vec<(Area, u32)>,
    pub validated: HashMap<String, Spread>,
    /// Cells whose style has rules.
    pub ruled: HashMap<String, Spread>,
    pub rules: Vec<Element>,
    pub cell_charts: Vec<Element>,
    pub notes: Vec<(Note, Option<(f64, f64)>)>,
    /// Shapes, with the cell that each is in.
    pub shapes: Vec<(Element, Option<(u32, u32)>)>,
    /// Rows whose texts are wanted for the names of columns, and those texts.
    pub wanted: HashSet<u32>,
    pub heads: HashMap<(u32, u32), String>,
}

impl Table {
    pub fn new(name: String, place: usize, tag: Element) -> Self {
        Self {
            name,
            place,
            sheet: Sheet::new(SheetKind::Cells),
            settings: Settings::default(),
            style: tag.attr("table:style-name"),
            tag,
            next_row: 0,
            next_col: 0,
            columns: Vec::new(),
            last_columns: (0, 0),
            row_groups: Groups::default(),
            column_groups: Groups::default(),
            header_rows: None,
            header_columns: None,
            grid: Grid::default(),
            covers: Vec::new(),
            validated: HashMap::new(),
            ruled: HashMap::new(),
            rules: Vec::new(),
            cell_charts: Vec::new(),
            notes: Vec::new(),
            shapes: Vec::new(),
            wanted: HashSet::new(),
            heads: HashMap::new(),
        }
    }

    pub fn column_look(&self, col: u32) -> u32 {
        self.columns.get(col as usize).copied().unwrap_or(0)
    }
}

/// Whether a row or a column cannot be seen.
pub fn is_hidden(e: &Element) -> bool {
    matches!(
        e.attr("table:visibility").as_deref(),
        Some("collapse" | "filter")
    )
}

impl Reader<'_, '_> {
    pub fn read_column(&mut self, e: &Element, table: &mut Table) {
        let first = table.next_col;
        let count = repeat(e, "table:number-columns-repeated").min(MAX_COLS - first);
        if count == 0 {
            return;
        }
        table.next_col += count;
        let style = e.attr("table:style-name").unwrap_or_default();
        let own = self.styles.find("table-column", &style);
        let own = own.and_then(|s| s.child("table-column-properties"));
        let width = own.and_then(|p| points(&p.attr("style:column-width")?));
        let breaks = own.is_some_and(|p| p.attr("fo:break-before").as_deref() == Some("page"));
        if breaks && first > 0 {
            table.settings.page.breaks[1].push((first, None, true));
        }
        let look = match e.attr("table:default-cell-style-name") {
            Some(name) => self.look(&name),
            None => 0,
        };
        let is_hidden = is_hidden(e);
        table.columns.resize(table.next_col as usize, look);
        if table.last_columns.1 != look || first == 0 {
            table.last_columns = (first, look);
        }
        table
            .grid
            .add_columns(count, if is_hidden { Some(0.0) } else { width });
        let level = table.column_groups.level();
        let is_folded = std::mem::take(&mut table.column_groups.is_folded);
        // Seven pixels a character, as Excel counts.
        let chars = width.map(|w| (w / 0.75 / 7.0 * 256.0).round() / 256.0);
        let is_plain = look == 0 && !is_hidden && level == 0 && !is_folded;
        if is_plain && table.next_col == MAX_COLS && count > 1 {
            // The columns after the last one that matters need no entry of their own.
            table.settings.usual_width = chars;
            return;
        }
        let flags = u16::from(is_hidden)
            | u16::from(chars.is_some()) << 1
            | (level as u16) << 8
            | u16::from(is_folded) << 12;
        let width = chars.unwrap_or(9.140_625);
        let columns = column(first + 1, first + count, width, look, flags);
        table.settings.columns.push(columns);
    }

    /// Writes everything that is known when the end of a table is reached.
    pub fn finish_table(&mut self, mut table: Table) -> Result<(), String> {
        let style = table.style.take().unwrap_or_default();
        let props = self.styles.props("table", &style);
        let color = props
            .color("tableooo:tab-color")
            .or_else(|| props.color("table:tab-color"));
        if let Some(color) = color {
            let color = Color::new(Tone::Rgb(color)).element("tabColor");
            table.settings.properties.push(color);
        }
        let is_hidden = props.is("table:display", "false");
        let is_from_right = props.is("style:writing-mode", "rl-tb");
        let view = self
            .views
            .of(&table.tag.attr("table:name").unwrap_or_default());
        let view = view.element(is_from_right, table.place == self.views.active);
        table.settings.views = vec![view];
        table.settings.has_row_height = true;
        table
            .settings
            .row_format
            .set_attr("defaultRowHeight", "12.8");
        table.settings.levels = (
            table.row_groups.deepest as u16 + 1,
            table.column_groups.deepest as u16 + 1,
        );
        self.read_page(&style, &mut table);
        self.read_protection(&mut table);
        self.add_lists(&mut table);
        self.add_print_names(&table);
        let looks: Vec<u32> = (0..self.book.looks.cells.len() as u32).collect();
        let settings = std::mem::take(&mut table.settings);
        settings.write(&mut table.sheet, &looks, self.book);
        self.write_rules(&mut table);
        self.write_shapes(&mut table)?;
        let state = is_hidden.then_some("hidden");
        self.book.add_sheet(&table.name, state, table.sheet);
        Ok(())
    }

    fn read_protection(&mut self, table: &mut Table) {
        if !table.tag.flag("table:protected", false) {
            return;
        }
        table.settings.is_protected = true;
        let own = table.settings.protection.clone();
        let mut protection = Element::new("sheetProtection")
            .with("objects", "1")
            .with("scenarios", "1");
        for (name, value) in own.attrs() {
            protection.set_attr(name, &value);
        }
        table.settings.protection = protection;
        if table
            .tag
            .attr("table:protection-key")
            .is_some_and(|k| !k.is_empty())
        {
            self.book.note(format!(
                "The sheet \"{}\" stays protected, but without its password.",
                table.name
            ));
        }
    }
}

/// What people may do on a protected sheet.
pub fn protection(e: &Element) -> Element {
    let mut out = Element::new("sheetProtection");
    for (name, option, is_usual) in [
        ("select-protected-cells", "selectLockedCells", true),
        ("select-unprotected-cells", "selectUnlockedCells", true),
        ("insert-columns", "insertColumns", false),
        ("insert-rows", "insertRows", false),
        ("delete-columns", "deleteColumns", false),
        ("delete-rows", "deleteRows", false),
        ("use-autofilter", "autoFilter", false),
        ("use-pivot", "pivotTables", false),
    ] {
        let given = e
            .attrs()
            .find(|(key, _)| key.rsplit(':').next() == Some(name));
        let is_allowed = given.map_or(is_usual, |(_, value)| value == "true");
        // The attributes say what is locked.
        if is_allowed != is_usual {
            out.set_attr(option, if is_allowed { "0" } else { "1" });
        }
    }
    out
}

/// The end of a span that starts at a row or column.
pub fn span_end(first: u32, count: u32, limit: u32) -> u32 {
    first.saturating_add(count - 1).min(limit - 1)
}
