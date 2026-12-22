//! Filters, sorting, and tables of an .xls.

use std::collections::HashSet;

use super::globals::Text;
use super::looks::{RawLooks, extend_change, read_old_change};
use super::records::{NEWER_HEADER, Record, read_area};
use super::rules::Context;
use crate::sheets::edit::format_number;
use crate::sheets::model::Area;
use crate::sheets::older::bytes::{Bytes, error_name, packed_number};
use crate::sheets::older::filters::{
    Column, Filter, FilterColumn, SortKey, Sorting, Table, auto_filter,
};
use crate::sheets::older::formula::{Formulas, Offsets, Tokens, Version};
use crate::sheets::older::looks::Looks;

struct RawTable {
    id: u32,
    table: Table,
    has_filter: bool,
    columns: Vec<FilterColumn>,
    sorting: Sorting,
}

#[derive(Default)]
pub struct Lists {
    /// Whether the sheet has buttons for filters.
    pub has_filter: bool,
    columns: Vec<FilterColumn>,
    tables: Vec<RawTable>,
    sorting: Sorting,
    /// What the sorting that is read is for: a kind, and the number of a table.
    sorted: Option<(u16, u32)>,
    pub unread: usize,
}

enum Operand {
    None,
    Value(String),
    /// Text that comes after both comparisons, with its length.
    Later(u8),
    Blanks,
    Others,
}

fn read_test(b: &mut Bytes<'_>) -> Option<(Operand, u8)> {
    let (kind, operator) = (b.u8()?, b.u8()?);
    let mut value = Bytes(b.take(8)?);
    let operand = match kind {
        2 => Operand::Value(format_number(packed_number(value.u32()?))),
        4 => Operand::Value(format_number(value.f64()?)),
        6 => {
            value.skip(4)?;
            Operand::Later(value.u8()?)
        }
        8 => {
            let (own, is_error) = (value.u8()?, value.u8()? != 0);
            Operand::Value(match own {
                own if is_error => error_name(own).into(),
                0 => "FALSE".into(),
                _ => "TRUE".into(),
            })
        }
        0x0C => Operand::Blanks,
        0x0E => Operand::Others,
        _ => Operand::None,
    };
    Some((operand, operator))
}

/// Reads a filter of one or two comparisons, which is all that Excel 2003 has.
fn read_filter(b: &mut Bytes<'_>, text: &Text) -> Option<FilterColumn> {
    let index = b.u16()?.into();
    let flags = b.u16()?;
    let tests = [read_test(b)?, read_test(b)?];
    let filter = if flags >> 4 & 1 != 0 {
        Some(Filter::Top {
            is_top: flags >> 5 & 1 != 0,
            is_percent: flags >> 6 & 1 != 0,
            count: flags >> 7,
        })
    } else {
        let mut found = Vec::new();
        for (operand, operator) in tests {
            found.push(match operand {
                Operand::None => continue,
                Operand::Value(value) => (operator, value),
                Operand::Later(count) => (operator, text.read(b, count.into())?),
                Operand::Blanks => (2, String::new()),
                Operand::Others => (5, " ".into()),
            });
        }
        match found.as_slice() {
            [] => None,
            [(2, value)] if value.is_empty() => Some(Filter::Values {
                blanks: true,
                texts: Vec::new(),
                dates: Vec::new(),
            }),
            _ => Some(Filter::Tests {
                joins: flags & 3 == 0,
                tests: found,
            }),
        }
    };
    Some(FilterColumn {
        index,
        hides_button: false,
        filter,
    })
}

impl Lists {
    pub fn read(&mut self, record: Record<'_>, text: &Text, ctx: &Context<'_>) -> Option<()> {
        match record.kind {
            0x9D => self.has_filter = true,
            0x9E => {
                self.has_filter = true;
                let column = read_filter(&mut record.bytes(), text)?;
                self.columns.push(column);
            }
            0x872 | 0x878 => {
                if self.read_table(record, text, ctx).is_none() {
                    self.unread += 1;
                }
            }
            0x877 => self.read_table_more(record)?,
            0x87E => self.read_newer_filter(record, ctx.looks)?,
            0x87F => self.read_sort_key(record)?,
            0x895 => {
                let mut b = record.newer();
                let flags = b.u16()?;
                let sorting = Sorting {
                    area: Some(read_wide_area(&mut b)?),
                    by_column: flags & 1 != 0,
                    minds_case: flags & 2 != 0,
                    keys: Vec::new(),
                };
                b.skip(4)?;
                let id = b.u32()?;
                let kind = flags >> 3 & 7;
                self.sorted = Some((kind, id));
                *self.sorting(kind, id)? = sorting;
            }
            _ => return None,
        }
        Some(())
    }

    fn sorting(&mut self, kind: u16, id: u32) -> Option<&mut Sorting> {
        match kind {
            1 | 3 => {
                let table = self.tables.iter_mut().find(|t| t.id == id)?;
                Some(&mut table.sorting)
            }
            _ => Some(&mut self.sorting),
        }
    }

    fn read_sort_key(&mut self, record: Record<'_>) -> Option<()> {
        let mut b = record.newer();
        let (kind, id) = self.sorted?;
        let flags = b.u16()?;
        // Colors and icons are left out.
        if flags >> 1 & 15 != 0 {
            return None;
        }
        let area = read_wide_area(&mut b)?;
        b.skip(8)?;
        let count = b.len32()?;
        let list = if count > 0 {
            Some(b.text(count)?)
        } else {
            None
        };
        let sorting = self.sorting(kind, id)?;
        sorting.keys.push(SortKey {
            area,
            is_descending: flags & 1 != 0,
            list,
            look: None,
        });
        Some(())
    }

    fn read_newer_filter(&mut self, record: Record<'_>, looks: &RawLooks) -> Option<()> {
        let joined = record.joined();
        let mut b = Bytes(joined.get(NEWER_HEADER..)?);
        let index: u32 = b.u16()?.into();
        let hides_button = b.u32()? != 0;
        let (kind, changing) = (b.u32()?, b.u32()?);
        let (values, dates) = (b.u32()?, b.u32()?);
        b.skip(6)?;
        let id = b.u32()?;
        b.skip(16)?;
        let filter = match kind {
            1 | 2 => {
                let mut change = read_old_change(&mut b, looks)?;
                let _ = extend_change(&mut b, &mut change);
                Some(Filter::Look {
                    change: change.into(),
                    is_fill: kind == 1,
                })
            }
            3 => {
                let (set, icon) = (b.u32()?, b.u32()?);
                Some(Filter::Icon {
                    set,
                    icon: (icon != u32::MAX).then_some(icon),
                })
            }
            _ if changing != 0 => Some(Filter::Changing(changing)),
            _ if values == 0 && dates == 0 => None,
            _ => Some(read_values(&mut b, values, dates)?),
        };
        let columns = if id == 0 || id == u32::MAX {
            self.has_filter = true;
            &mut self.columns
        } else {
            &mut self.tables.iter_mut().find(|t| t.id == id)?.columns
        };
        // It says more than the older record for the same column.
        let old = columns.iter().position(|c| c.index == index);
        let old = old.and_then(|i| columns.remove(i).filter);
        columns.push(FilterColumn {
            index,
            hides_button,
            filter: filter.or(old),
        });
        Some(())
    }

    fn read_table(&mut self, record: Record<'_>, text: &Text, ctx: &Context<'_>) -> Option<()> {
        let joined = record.joined();
        let mut b = Bytes(joined.get(NEWER_HEADER..)?);
        b.skip(7)?;
        let count = b.u16()?;
        b.skip(6)?;
        let areas: Vec<Area> = (0..count).map_while(|_| read_area(&mut b)).collect();
        let area = *areas.first()?;
        let source = b.u32()?;
        let id = b.u32()?;
        let (has_header, has_totals) = (b.u32()? != 0, b.u32()? != 0);
        b.skip(12)?;
        let flags = b.u32()?;
        b.skip(12 + 4 + 16)?;
        let on = |bit: u32| flags >> bit & 1 != 0;
        // A single cell that is connected to an XML file.
        if on(9) {
            return Some(());
        }
        let name = b.long_text()?;
        let count = b.u16()?;
        if on(14) {
            b.long_text()?;
        }
        if on(20) {
            b.long_text()?;
        }
        let mut own = RawTable {
            id,
            table: Table {
                name,
                comment: None,
                area,
                has_header,
                has_totals,
                columns: Vec::new(),
                filter: None,
                sorting: None,
                style: None,
                parts: [false; 4],
                looks: Vec::new(),
            },
            has_filter: on(1),
            columns: Vec::new(),
            sorting: Sorting::default(),
        };
        for index in 0..count.min(256) {
            read_column(&mut b, &mut own, index.into(), source, text, ctx)?;
        }
        self.tables.push(own);
        Some(())
    }

    fn read_table_more(&mut self, record: Record<'_>) -> Option<()> {
        let joined = record.joined();
        let mut b = Bytes(joined.get(NEWER_HEADER..)?);
        let kind = b.u16()?;
        let id = b.u32()?;
        let table = &mut self.tables.iter_mut().find(|t| t.id == id)?.table;
        match kind {
            1 => {
                let flags = b.u16()?;
                table.parts = [0, 1, 2, 3].map(|bit| flags >> bit & 1 != 0);
                table.style = Some(b.long_text()?).filter(|n| !n.is_empty());
            }
            2 => {
                let name = b.long_text()?;
                if !name.is_empty() {
                    table.name = name;
                }
                table.comment = b.long_text().filter(|c| !c.is_empty());
            }
            _ => {}
        }
        Some(())
    }

    /// The filter of the sheet itself, and its tables. `area` is where the filter is.
    pub fn build(
        self,
        area: Option<Area>,
        looks: &mut Looks,
    ) -> (Option<crate::sheets::xml::Element>, Vec<Table>) {
        let sorting = self.sorting.element();
        let filter = match area.filter(|_| self.has_filter) {
            Some(area) => Some(auto_filter(area, self.columns, sorting, looks)),
            None => sorting,
        };
        let mut known = HashSet::new();
        let mut tables = Vec::new();
        for mut own in self.tables {
            if !known.insert(own.id) {
                continue;
            }
            let sorting = own.sorting.element();
            if own.has_filter && own.table.has_header {
                let mut area = own.table.area;
                area.bottom -= u32::from(own.table.has_totals && area.rows() > 1);
                own.table.filter = Some(auto_filter(area, own.columns, None, looks));
            }
            own.table.sorting = sorting;
            tables.push(own.table);
        }
        (filter, tables)
    }
}

fn read_wide_area(b: &mut Bytes<'_>) -> Option<Area> {
    let (top, bottom) = (b.u32()?, b.u32()?);
    let (left, right) = (b.u32()?, b.u32()?);
    let is_fine = top <= bottom && left <= right && bottom <= 0xFFFF && right <= 0xFF;
    is_fine.then(|| Area::new((top, left), (bottom, right)))
}

fn read_values(b: &mut Bytes<'_>, values: u32, dates: u32) -> Option<Filter> {
    let mut texts = Vec::new();
    let mut blanks = false;
    for _ in 0..values {
        match read_test(b)?.0 {
            Operand::Value(value) => texts.push(value),
            Operand::Later(count) => texts.push(b.text(count.into())?),
            Operand::Blanks => blanks = true,
            _ => {}
        }
    }
    let mut groups = Vec::new();
    for _ in 0..dates {
        let (year, month) = (b.u16()?, b.u16()?);
        let day = b.u32()? as u16;
        let time = [b.u16()?, b.u16()?, b.u16()?];
        b.skip(6)?;
        let group = b.u32()?;
        let parts = [year, month, day, time[0], time[1], time[2]];
        groups.push((parts, group as usize + 1));
    }
    Some(Filter::Values {
        blanks,
        texts,
        dates: groups,
    })
}

fn read_column(
    b: &mut Bytes<'_>,
    own: &mut RawTable,
    index: u32,
    source: u32,
    text: &Text,
    ctx: &Context<'_>,
) -> Option<()> {
    b.skip(12)?;
    let total = b.u32()?;
    let total_look = b.len32()?;
    b.skip(4)?;
    let flags = b.u32()?;
    let on = |bit: u32| flags >> bit & 1 != 0;
    let new_look = b.len32()?;
    b.skip(4)?;
    let name = b.long_text()?;
    // Since Excel 2007 the caption is only written when the name is from a data source.
    let caption = b.long_text()?;
    b.skip(total_look)?;
    b.skip(new_look)?;
    if on(0) {
        let size = b.len32()?;
        b.skip(2)?;
        let mut filter = Bytes(b.take(size)?);
        if let Some(mut column) = read_filter(&mut filter, text) {
            column.index = index;
            column.hides_button = on(1);
            own.columns.push(column);
        }
    }
    if on(2) {
        let count = b.u16()?;
        for _ in 0..count {
            // Where the values are in an XML file.
            b.skip(8)?;
            b.long_text()?;
        }
    }
    let formula = |tokens: &[u8]| {
        let formulas = Formulas {
            version: Version::Xls,
            names: ctx.links,
        };
        let tokens = Tokens { tokens, extra: &[] };
        formulas.text(tokens, (0, 0), Offsets::Marked)
    };
    if on(3) {
        let size = b.len16()?;
        b.skip(size)?;
    }
    let mut total_formula = None;
    if on(7) {
        let size = b.len16()?;
        total_formula = formula(b.take(size)?);
        if on(8) {
            return None;
        }
    }
    let total_text = if on(10) { Some(b.long_text()?) } else { None };
    // A list on a web server has more that is not known.
    if source == 1 {
        return None;
    }
    if source == 3 {
        b.skip(4)?;
    }
    if !own.table.has_header {
        let size = b.len32()?;
        b.skip(size)?;
        if on(9) {
            b.long_text()?;
        }
    }
    own.table.columns.push(Column {
        name: if caption.is_empty() { name } else { caption },
        // A formula of its own that cannot be read stays in the cell.
        total: if total == 9 && total_formula.is_none() {
            0
        } else {
            total
        },
        total_text,
        total_formula,
        formula: None,
        looks: Vec::new(),
    });
    Some(())
}
