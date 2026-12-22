//! The parts of an .xlsb for other workbooks and programs that its formulas use.

use super::globals::Globals;
use super::records::{Record, Records, maybe_text, text};
use crate::sheets::older::bytes::{Bytes, error_name};
use crate::sheets::older::outside::{Item, Known, Outside, OutsideName, read_place};
use crate::sheets::package::Package;

/// Values that all other workbooks together may have.
const MAX_VALUES: usize = 1 << 20;

impl Globals {
    /// Reads the parts that the workbook is connected to. `target` finds a part by its connection.
    pub fn read_outside(
        &mut self,
        package: &mut Package<'_>,
        target: impl Fn(&str) -> Option<String>,
    ) -> Result<(), String> {
        let mut left = MAX_VALUES;
        for (index, link) in std::mem::take(&mut self.outside) {
            let Some(part) = target(&link) else {
                continue;
            };
            let Some(content) = package.bytes(&part)? else {
                continue;
            };
            let links = package.relationships(&part)?;
            let address = |id: &str| {
                let link = links.iter().find(|l| l.id == id)?;
                Some(link.target.clone())
            };
            let mut reader = Reader {
                names: Vec::new(),
                source: None,
                name: None,
                sheet: 0,
                row: 0,
                left: &mut left,
            };
            for record in Records::new(&content) {
                let _ = reader.record(record, &address);
            }
            if let Some(source) = reader.source {
                self.links.set_outside(index, source, reader.names);
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct Named {
    item: Item,
    formula: Option<String>,
    sheet: usize,
    flags: u16,
}

struct Reader<'r> {
    names: Vec<String>,
    source: Option<Outside>,
    /// The name or item whose records come now.
    name: Option<Named>,
    sheet: usize,
    row: u32,
    left: &'r mut usize,
}

impl Reader<'_> {
    fn record(
        &mut self,
        record: Record<'_>,
        address: &dyn Fn(&str) -> Option<String>,
    ) -> Option<()> {
        let mut b = record.bytes();
        match record.kind {
            0x168 => {
                let kind = b.u16()?;
                let (first, second) = (text(&mut b)?, maybe_text(&mut b)?.unwrap_or_default());
                self.source = Some(match kind {
                    1 => Outside::Program {
                        service: first,
                        topic: second,
                        items: Vec::new(),
                    },
                    2 => Outside::Object {
                        address: address(&first)?,
                        program: second,
                        items: Vec::new(),
                    },
                    _ => Outside::Book {
                        address: address(&first)?,
                        sheets: Vec::new(),
                        names: Vec::new(),
                        cells: Vec::new(),
                    },
                });
            }
            0x167 => {
                let count = b.u32()?;
                if let Outside::Book { sheets, .. } = self.source.as_mut()? {
                    sheets.extend((0..count).map_while(|_| text(&mut b)));
                }
            }
            0x241 => {
                let mut name = Named::default();
                name.item.name = text(&mut b)?;
                self.name = Some(name);
            }
            0x242 => {
                let item = &mut self.name.as_mut()?.item;
                (item.rows, item.cols) = (b.len32()?, b.len32()?);
            }
            0x244 => self.value(Known::Number(b.f64()?)),
            0x245 => self.value(Known::Error(error_name(b.u8()?))),
            0x246 => self.value(Known::Text(text(&mut b)?)),
            0x247 => self.value(Known::Empty),
            0x248 => self.value(Known::Bool(b.u8()? != 0)),
            0x249 => {
                let size = b.len32()?;
                let mut formula = Bytes(b.take(size)?);
                if let Outside::Book { sheets, .. } = self.source.as_ref()? {
                    self.name.as_mut()?.formula = read_place(&mut formula, sheets);
                }
            }
            0x24A => {
                let name = self.name.as_mut()?;
                name.flags = b.u16()?;
                name.sheet = b.len32()?;
            }
            0x24B => self.add_name()?,
            0x16B => self.sheet = b.len32()?,
            0x16E => self.row = b.u32()?,
            0x16F..=0x173 => {
                let col = b.u32()?;
                let value = match record.kind {
                    0x16F => Known::Empty,
                    0x170 => Known::Number(b.f64()?),
                    0x171 => Known::Bool(b.u8()? != 0),
                    0x172 => Known::Error(error_name(b.u8()?)),
                    _ => Known::Text(text(&mut b)?),
                };
                if let Outside::Book { cells, .. } = self.source.as_mut()?
                    && *self.left > 0
                {
                    *self.left -= 1;
                    cells.push((self.sheet, self.row, col, value));
                }
            }
            _ => {}
        }
        Some(())
    }

    fn add_name(&mut self) -> Option<()> {
        let Named {
            mut item,
            formula,
            sheet,
            flags,
        } = self.name.take()?;
        self.names.push(item.name.clone());
        match self.source.as_mut()? {
            Outside::Book { names, .. } => names.push(OutsideName {
                name: item.name,
                formula,
                sheet: sheet.checked_sub(1),
            }),
            Outside::Program { items, .. } | Outside::Object { items, .. } => {
                item.updates = flags & 2 != 0;
                item.is_picture = flags & 4 != 0;
                item.is_ole = flags & 8 != 0;
                if item.rows.checked_mul(item.cols) != Some(item.values.len()) {
                    item.values.clear();
                }
                items.push(item);
            }
        }
        Some(())
    }

    fn value(&mut self, value: Known) {
        if let Some(name) = &mut self.name
            && *self.left > 0
        {
            *self.left -= 1;
            name.item.values.push(value);
        }
    }
}
