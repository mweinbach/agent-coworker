//! Filters, sorting, and tables of an .xlsb.

use super::records::{Record, Records, maybe_text, read_area, read_formula, text};
use crate::sheets::edit::format_number;
use crate::sheets::model::Area;
use crate::sheets::older::bytes::Bytes;
use crate::sheets::older::filters::{
    Column, Filter, FilterColumn, SortKey, SortLook, Sorting, Table, auto_filter,
};
use crate::sheets::older::formula::{Formulas, Offsets, TableName, Version};
use crate::sheets::older::looks::Looks;
use crate::sheets::older::names::Links;
use crate::sheets::xml::Element;

/// No change of the look.
const NONE: u32 = u32::MAX;

/// The filter of a sheet or a table, and how it was sorted.
#[derive(Default)]
pub struct Filters {
    area: Option<Area>,
    columns: Vec<FilterColumn>,
    sorting: Sorting,
}

impl Filters {
    /// Reads a record when it is about a filter or sorting.
    pub fn read(&mut self, record: Record<'_>) -> Option<()> {
        let mut b = record.bytes();
        match record.kind {
            161 => self.area = Some(read_area(&mut b)?),
            163 => {
                let index = b.u32()?;
                self.columns.push(FilterColumn {
                    index,
                    hides_button: b.u16()? & 3 != 0,
                    filter: None,
                });
            }
            165 => {
                let blanks = b.u32()? != 0;
                self.set(Filter::Values {
                    blanks,
                    texts: Vec::new(),
                    dates: Vec::new(),
                })?;
            }
            167 => {
                if let Filter::Values { texts, .. } = self.filter()? {
                    texts.push(text(&mut b)?);
                }
            }
            168 => {
                let change = b.u32()?;
                let is_fill = b.u32()? != 0;
                self.set(Filter::Known { change, is_fill })?;
            }
            169 => {
                let (set, icon) = (b.u32()?, b.u32()?);
                self.set(Filter::Icon {
                    set,
                    icon: (icon != NONE).then_some(icon),
                })?;
            }
            170 => {
                let flags = b.u8()?;
                let count = b.f64()?;
                self.set(Filter::Top {
                    is_top: flags & 1 != 0,
                    is_percent: flags & 2 != 0,
                    count: count.clamp(1.0, 500.0) as u16,
                })?;
            }
            171 => {
                let kind = b.u32()?;
                self.set(Filter::Changing(kind))?;
            }
            172 => {
                let joins = b.u32()? != 0;
                self.set(Filter::Tests {
                    joins,
                    tests: Vec::new(),
                })?;
            }
            174 => {
                let (kind, operator) = (b.u8()?, b.u8()?);
                let mut value = Bytes(b.take(8)?);
                let test = match kind {
                    4 => (operator, format_number(value.f64()?)),
                    6 => (operator, text(&mut b)?),
                    8 => (operator, value.u8()?.min(1).to_string()),
                    // Cells without a value, and those with any.
                    0x0C => (2, String::new()),
                    0x0E => (5, " ".into()),
                    _ => return None,
                };
                if let Filter::Tests { tests, .. } = self.filter()? {
                    tests.push(test);
                }
            }
            175 => {
                let (year, month) = (b.u16()?, b.u16()?);
                let day = b.u32()? as u16;
                let parts = [year, month, day, b.u16()?, b.u16()?, b.u16()?];
                b.skip(6)?;
                let count = b.len32()?.saturating_add(1);
                if let Filter::Values { dates, .. } = self.filter()? {
                    dates.push((parts, count));
                }
            }
            530 => {
                let flags = b.u16()?;
                self.sorting = Sorting {
                    area: Some(read_area(&mut b)?),
                    by_column: flags & 1 != 0,
                    minds_case: flags & 2 != 0,
                    keys: Vec::new(),
                };
            }
            532 => {
                let flags = b.u16()?;
                let area = read_area(&mut b)?;
                let (first, second) = (b.u32()?, b.u32()?);
                self.sorting.keys.push(SortKey {
                    area,
                    is_descending: flags & 1 != 0,
                    list: maybe_text(&mut b)?.filter(|l| !l.is_empty()),
                    look: match flags >> 1 & 15 {
                        1 => Some(SortLook::Fill(first)),
                        2 => Some(SortLook::Font(first)),
                        3 => Some(SortLook::Icon {
                            set: first,
                            icon: (second != NONE).then_some(second),
                        }),
                        _ => None,
                    },
                });
            }
            _ => {}
        }
        Some(())
    }

    fn set(&mut self, filter: Filter) -> Option<()> {
        self.columns.last_mut()?.filter = Some(filter);
        Some(())
    }

    fn filter(&mut self) -> Option<&mut Filter> {
        self.columns.last_mut()?.filter.as_mut()
    }

    /// The filter and the sorting. A sheet has the sorting inside of its filter.
    pub fn build(self, is_table: bool, looks: &mut Looks) -> (Option<Element>, Option<Element>) {
        let sorting = self.sorting.element();
        match self.area {
            Some(area) if is_table => {
                let filter = auto_filter(area, self.columns, None, looks);
                (Some(filter), sorting)
            }
            Some(area) => (Some(auto_filter(area, self.columns, sorting, looks)), None),
            None => (None, sorting),
        }
    }
}

/// The number and the name of a table, from its first record.
pub fn table_name(b: &mut Bytes<'_>) -> Option<(u32, TableName)> {
    b.skip(20)?;
    let id = b.u32()?;
    b.skip(4 * 10)?;
    let (name, shown) = (maybe_text(b)?, maybe_text(b)?);
    let own = TableName {
        name: shown.or(name)?,
        columns: Vec::new(),
    };
    Some((id, own))
}

/// The name of a column, from its first record.
pub fn column_name(b: &mut Bytes<'_>) -> Option<String> {
    b.skip(24)?;
    let (name, caption) = (maybe_text(b)?, maybe_text(b)?);
    caption.or(name)
}

/// Reads the part of a table. None when it is not an ordinary one or is damaged.
pub fn read_table(part: &[u8], links: &Links, looks: &mut Looks) -> Option<Table> {
    let formulas = Formulas {
        version: Version::Xlsb,
        names: links,
    };
    let mut table = None;
    let mut filters = Filters::default();
    for record in Records::new(part) {
        let mut b = record.bytes();
        if record.kind == 343 {
            table = Some(start_table(&mut b)?);
            continue;
        }
        let own = table.as_mut()?;
        match record.kind {
            347 => own.columns.push(read_column(&mut b)?),
            // A formula that all cells of the column have, and the one below them.
            351 | 352 => {
                let column = own.columns.last_mut()?;
                let text = b
                    .skip(1)
                    .and_then(|()| read_formula(&mut b))
                    .and_then(|f| formulas.text(f, (0, 0), Offsets::Marked));
                if record.kind == 351 {
                    column.formula = text;
                } else {
                    column.total_formula = text;
                }
            }
            513 => {
                let flags = b.u16()?;
                own.parts = [0, 1, 2, 3].map(|bit| flags >> bit & 1 != 0);
                own.style = maybe_text(&mut b)?;
            }
            _ => {
                let _ = filters.read(record);
            }
        }
    }
    let mut table = table?;
    for column in &mut table.columns {
        // A formula of its own that cannot be read stays in the cell.
        if column.total == 9 && column.total_formula.is_none() {
            column.total = 0;
        }
    }
    (table.filter, table.sorting) = filters.build(true, looks);
    Some(table)
}

fn start_table(b: &mut Bytes<'_>) -> Option<Table> {
    let area = read_area(b)?;
    b.skip(8)?;
    let (has_header, has_totals) = (b.u32()? != 0, b.u32()? != 0);
    let flags = b.u32()?;
    // A single cell that is connected to an XML file.
    if flags & 2 != 0 {
        return None;
    }
    let looks = named_looks(
        b,
        &[
            "headerRowDxfId",
            "dataDxfId",
            "totalsRowDxfId",
            "tableBorderDxfId",
            "headerRowBorderDxfId",
            "totalsRowBorderDxfId",
        ],
    )?;
    b.skip(4)?;
    let (name, shown) = (maybe_text(b)?, maybe_text(b)?);
    Some(Table {
        name: shown.or(name)?,
        comment: maybe_text(b)?.filter(|c| !c.is_empty()),
        area,
        has_header,
        has_totals,
        columns: Vec::new(),
        filter: None,
        sorting: None,
        style: None,
        parts: [false; 4],
        looks,
    })
}

fn read_column(b: &mut Bytes<'_>) -> Option<Column> {
    b.skip(4)?;
    let total = b.u32()?;
    let looks = named_looks(b, &["headerRowDxfId", "dataDxfId", "totalsRowDxfId"])?;
    b.skip(4)?;
    let (name, caption) = (maybe_text(b)?, maybe_text(b)?);
    Some(Column {
        name: caption.or(name)?,
        total,
        total_text: maybe_text(b)?.filter(|t| !t.is_empty()),
        looks,
        ..Column::default()
    })
}

fn named_looks(b: &mut Bytes<'_>, names: &[&'static str]) -> Option<Vec<(&'static str, u32)>> {
    let mut looks = Vec::new();
    for name in names {
        let change = b.u32()?;
        if change != NONE {
            looks.push((*name, change));
        }
    }
    Some(looks)
}
