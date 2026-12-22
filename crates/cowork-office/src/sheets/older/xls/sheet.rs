//! One sheet of an .xls: its settings, and the order in which its parts are read.

use super::cells::{SheetCells, row_defaults, tab_color};
use super::drawing::{Shapes, Store, whole_chart};
use super::globals::Globals;
use super::grid::Sizes;
use super::lists::Lists;
use super::records::{BEGIN, EOF, Record, Records, read_area, read_areas, read_small_area};
use super::rules::{Context, Rules};
use crate::sheets::model::{MAX_COLS, cell_name};
use crate::sheets::older::book::{Book, Links, Sheet, SheetKind};
use crate::sheets::older::bytes::Bytes;
use crate::sheets::older::formula::Version;
use crate::sheets::older::links::Link;
use crate::sheets::older::print::paper_flags;
use crate::sheets::older::settings::{Settings, column};
use crate::sheets::older::views::{Pane, pane_name};
use crate::sheets::xml::Element;

/// What the sheets of a workbook have in common while they are read.
pub struct Shared<'s> {
    pub globals: &'s Globals,
    /// Everything in the workbook.
    pub stream: &'s [u8],
    pub pictures: &'s mut Store,
    pub version: Version,
    /// The new number of each cell format.
    pub looks: &'s [u32],
    /// Cells that the workbook may still have.
    pub cells: &'s mut usize,
    /// Bytes that may still be read, so that sheets cannot share theirs over and over.
    pub bytes: &'s mut usize,
}

/// Reads a sheet and adds it to the workbook. `name` and `state` are from the list of sheets.
pub fn read(
    records: Records<'_>,
    index: usize,
    name: &str,
    state: Option<&str>,
    shared: &mut Shared<'_>,
    book: &mut Book,
) -> Result<(), String> {
    let mut records = records;
    let globals = shared.globals;
    let ctx = Context {
        looks: &globals.looks,
        links: &globals.links,
    };
    let mut sheet = Sheet::new(SheetKind::Cells);
    let mut own = Settings::default();
    let mut cells = SheetCells::default();
    let mut rules = Rules::default();
    let mut lists = Lists::default();
    let mut shapes = Shapes::default();
    let mut sizes = Sizes::default();
    let mut depth = 0;
    let mut in_view = false;
    records.next();
    let start = records.place();
    for record in records.by_ref() {
        if record.kind == EOF {
            if depth == 0 {
                break;
            }
            depth -= 1;
            continue;
        }
        if record.kind == BEGIN {
            if depth == 0 {
                shapes.add_chart(record.place);
            }
            depth += 1;
            continue;
        }
        if let Some(lost) = left_out(record.kind) {
            book.note(lost);
        }
        // A chart inside of the sheet, or a view that someone saved with settings of its own.
        match record.kind {
            0x1AA => in_view = true,
            0x1AB => in_view = false,
            _ => {}
        }
        if depth > 0 || in_view {
            continue;
        }
        if record.kind == super::records::FORMULA || record.kind < 0x100 || record.kind >= 0x200 {
            let _ = cells.read(record, globals, shared.cells);
        }
        let _ = own.read(record, globals);
        let _ = rules.read(record, &ctx);
        let _ = lists.read(record, &globals.text, &ctx);
        let _ = sizes.read(record);
        let _ = shapes.read(record, globals);
    }
    let used = records.place().saturating_sub(start);
    *shared.bytes = shared
        .bytes
        .checked_sub(used)
        .ok_or("The workbook is damaged and cannot be read.")?;
    if cells.is_cut {
        book.note("Only the first cells were read, because the workbook has too many.");
    }
    if own.is_dialog {
        book.note(format!(
            "The dialog sheet \"{name}\" is empty now. Newer workbooks do not have such sheets."
        ));
    }
    own.write(&mut sheet, shared.looks, book);
    let filter_area = globals.links.filter_area(index, shared.version);
    let (filter, tables) = lists.build(filter_area, &mut book.looks);
    if let Some(filter) = filter {
        sheet.add(filter);
    }
    rules.write(&mut sheet, book);
    book.add_tables(&mut sheet, tables);
    let outcome = cells.write(&mut sheet.cells, shared.looks, globals, shared.version);
    book.unread += outcome.unread;
    if !shapes.is_empty() {
        shapes.write(&mut sheet, &sizes.grid(), shared, book)?;
    }
    book.add_sheet(name, state, sheet);
    Ok(())
}

/// What the new workbook does not get, by the record that says it is there.
fn left_out(kind: u16) -> Option<&'static str> {
    Some(match kind {
        0xAF => "The scenarios of sheets are left out. Their cells keep the values they have now.",
        0xE9 => "Pictures behind the cells of sheets are left out.",
        0x1AA => "Views of sheets that people saved are left out.",
        0x1AD => "Cells with data from outside keep their values, but cannot be refreshed.",
        0x866 => "Pictures in headers and footers are left out.",
        _ => return None,
    })
}

/// Reads a sheet that is one large chart.
pub fn read_chart(
    records: Records<'_>,
    name: &str,
    state: Option<&str>,
    shared: &mut Shared<'_>,
    book: &mut Book,
) -> Result<(), String> {
    let mut records = records;
    let place = records.place();
    let mut sheet = Sheet::new(SheetKind::Chart);
    let mut own = Settings::default();
    records.next();
    let mut depth = 0;
    let start = records.place();
    for record in records.by_ref() {
        match record.kind {
            BEGIN => depth += 1,
            EOF if depth == 0 => break,
            EOF => depth -= 1,
            _ if depth > 0 => {}
            _ => {
                let _ = own.read(record, shared.globals);
            }
        }
    }
    let used = records.place().saturating_sub(start);
    *shared.bytes = shared
        .bytes
        .checked_sub(used)
        .ok_or("The workbook is damaged and cannot be read.")?;
    own.write_chart(&mut sheet, book);
    if let Some(part) = super::chart::add(shared.stream, place, shared.globals, book) {
        let mut links = Links::default();
        let id = links.add("chart", &part);
        book.add_shapes(&mut sheet, &whole_chart(&id), &links)?;
    } else {
        book.note(format!(
            "The chart on the sheet \"{name}\" could not be read."
        ));
    }
    book.add_sheet(name, state, sheet);
    Ok(())
}

impl Settings {
    fn read(&mut self, record: Record<'_>, globals: &Globals) -> Option<()> {
        let mut b = record.bytes();
        let text = &globals.text;
        match record.kind {
            0x0C => self.calculate("iterateCount", b.u16()?, 100),
            0x0D => {
                let mode = b.u16()?;
                if !self.is_counted && mode != 1 {
                    let name = if mode == 0 { "manual" } else { "autoNoTable" };
                    self.calculation.set_attr("calcMode", name);
                }
            }
            0x0F => {
                if b.u16()? == 0 {
                    self.calculation.set_attr("refMode", "R1C1");
                }
            }
            0x10 => {
                let delta = b.f64()?;
                if delta.is_finite() && delta != 0.001 {
                    self.calculation
                        .set_attr("iterateDelta", &delta.to_string());
                }
            }
            0x11 => self.calculate("iterate", b.u16()?, 0),
            0x12 => self.is_protected |= b.u16()? != 0,
            0x13 => {
                let password = b.u16()?;
                if password != 0 {
                    self.protection
                        .set_attr("password", &format!("{password:04X}"));
                }
            }
            0x63 | 0xDD => {
                if b.u16()? != 0 {
                    let name = if record.kind == 0x63 {
                        "objects"
                    } else {
                        "scenarios"
                    };
                    self.protection.set_attr(name, "1");
                }
            }
            0x867 => self.read_permissions(record)?,
            0x14 | 0x15 => {
                if record.data.is_empty() {
                    return None;
                }
                let count = if text.is_old() {
                    b.u8()?.into()
                } else {
                    b.len16()?
                };
                let own = text.read(&mut b, count)?;
                self.page.texts[usize::from(record.kind - 0x14)] = own;
            }
            0x1A | 0x1B => {
                let count = b.u16()?;
                let list = &mut self.page.breaks[usize::from(record.kind == 0x1A)];
                for _ in 0..count {
                    let place = b.u16()?.into();
                    let ends = if text.is_old() {
                        None
                    } else {
                        Some((b.u16()?, b.u16()?))
                    };
                    list.push((place, ends.map(|(from, to)| (from.into(), to.into())), true));
                }
            }
            0x26..=0x29 => self.page.margins[usize::from(record.kind - 0x26)] = Some(b.f64()?),
            0x2A => self.page.prints_headings = b.u16()? != 0,
            0x2B => self.page.prints_grid = b.u16()? != 0,
            0x83 => self.page.is_centered.0 = b.u16()? != 0,
            0x84 => self.page.is_centered.1 = b.u16()? != 0,
            0x89C => self.read_other_headers(record)?,
            0xA1 => self.read_setup(record)?,
            0x1D => self.read_selection(record)?,
            0x41 => {
                let split = (b.u16()?, b.u16()?);
                let first = (b.u16()?.into(), b.u16()?.into());
                let active = b.u16()?;
                let view = self.views.last_mut()?;
                let is_frozen = view.attr("frozen").is_some();
                view.remove_attr("frozen");
                let pane = Pane {
                    split: (split.0.into(), split.1.into()),
                    first,
                    active,
                    is_frozen,
                };
                view.children
                    .insert(0, crate::sheets::xml::Node::Element(pane.element()));
            }
            0xA0 => {
                let (part, whole) = (b.u16()?, b.u16()?);
                let scale = f64::from(part) / f64::from(whole) * 100.0;
                if (10.0..=400.0).contains(&scale) {
                    let scale = format!("{scale:.0}");
                    self.views.last_mut()?.set_attr("zoomScale", &scale);
                }
            }
            0x23E => self.read_view(record)?,
            0x55 => self.base_width = Some(b.u16()?),
            0x99 => self.usual_width = Some(f64::from(b.u16()?) / 256.0),
            0x7D => self.read_columns(record)?,
            0x80 => {
                b.skip(4)?;
                self.levels = (b.u16()?, b.u16()?);
            }
            0x81 => self.read_properties(b.u16()?),
            0x225 => {
                self.has_row_height = true;
                row_defaults(record, &mut self.row_format)?;
            }
            0xE5 => self.merges.extend(read_areas(&mut b)),
            0x1B8 => {
                let area = read_area(&mut b)?;
                let joined = record.joined();
                let mut b = Bytes(joined.get(24..)?);
                self.links.push(Link::read(area, &mut b)?);
            }
            0x800 => {
                b.skip(2)?;
                let area = read_area(&mut b)?;
                let count = b.0.len() / 2;
                let tip = b.wide(count)?;
                let link = self.links.iter_mut().rev().find(|l| l.area == area)?;
                link.tip = Some(tip.trim_end_matches('\0').to_owned());
            }
            0x862 => {
                let color = tab_color(record)?;
                self.properties.push(color);
            }
            0x1BA => {
                let name = b.long_text()?;
                if !name.is_empty() {
                    self.properties.set_attr("codeName", &name);
                }
            }
            0x9B => self.properties.set_attr("filterMode", "1"),
            _ => return None,
        }
        Some(())
    }

    fn calculate(&mut self, name: &str, value: u16, usual: u16) {
        if value != usual {
            self.calculation.set_attr(name, &value.to_string());
        }
    }

    fn read_permissions(&mut self, record: Record<'_>) -> Option<()> {
        let mut b = record.newer();
        if b.u16()? != 2 {
            return None;
        }
        b.skip(1)?;
        if b.u32()? != u32::MAX {
            return None;
        }
        let allowed = b.u32()?;
        for (bit, name) in [
            (2, "formatCells"),
            (3, "formatColumns"),
            (4, "formatRows"),
            (5, "insertColumns"),
            (6, "insertRows"),
            (7, "insertHyperlinks"),
            (8, "deleteColumns"),
            (9, "deleteRows"),
            (11, "sort"),
            (12, "autoFilter"),
            (13, "pivotTables"),
        ] {
            if allowed >> bit & 1 != 0 {
                self.protection.set_attr(name, "0");
            }
        }
        for (bit, name) in [(10, "selectLockedCells"), (14, "selectUnlockedCells")] {
            if allowed >> bit & 1 == 0 {
                self.protection.set_attr(name, "1");
            }
        }
        Some(())
    }

    fn read_other_headers(&mut self, record: Record<'_>) -> Option<()> {
        let joined = record.joined();
        let mut b = Bytes(joined.get(super::records::NEWER_HEADER..)?);
        // Views that someone saved have an identifier here.
        if b.take(16)?.iter().any(|b| *b != 0) {
            return None;
        }
        let flags = b.u16()?;
        self.page.has_even = flags & 1 != 0;
        self.page.has_first = flags & 2 != 0;
        self.page.keeps_size = flags & 4 == 0;
        self.page.ignores_margins = flags & 8 == 0;
        let counts = [b.len16()?, b.len16()?, b.len16()?, b.len16()?];
        for (i, count) in counts.into_iter().enumerate() {
            if count > 0 {
                self.page.texts[i + 2] = b.long_text()?;
            }
        }
        Some(())
    }

    fn read_setup(&mut self, record: Record<'_>) -> Option<()> {
        let mut b = record.bytes();
        let paper = b.u16()?;
        let scale = b.u16()?;
        let first = b.i16()?;
        let fits = (b.u16()?, b.u16()?);
        let flags = b.u16()?;
        let sharpness = (b.u16()?, b.u16()?);
        self.page.header_margin = Some(b.f64()?);
        self.page.footer_margin = Some(b.f64()?);
        let copies = b.u16()?;
        self.page.setup = Some(paper_flags(
            paper, scale, first, fits, flags, sharpness, copies,
        ));
        Some(())
    }

    fn read_selection(&mut self, record: Record<'_>) -> Option<()> {
        let mut b = record.bytes();
        let pane = b.u8()?;
        let (row, col) = (b.u16()?, b.u16()?);
        let active = b.u16()?;
        let count = b.u16()?;
        let areas: Vec<String> = (0..count)
            .map_while(|_| read_small_area(&mut b))
            .map(|a| a.to_string())
            .collect();
        let view = self.views.last_mut()?;
        let mut e = Element::new("selection");
        if let Some(name) = pane_name(pane.into()).filter(|n| *n != "topLeft") {
            e.set_attr("pane", name);
        }
        e.set_attr("activeCell", &cell_name(row.into(), col.into()));
        if active > 0 && active < count {
            e.set_attr("activeCellId", &active.to_string());
        }
        e.set_attr("sqref", &areas.join(" "));
        if !areas.is_empty() && view.all("selection").count() < 4 {
            view.push(e);
        }
        Some(())
    }

    fn read_view(&mut self, record: Record<'_>) -> Option<()> {
        let mut b = record.bytes();
        let flags = b.u16()?;
        let (row, col, color) = (b.u16()?, b.u16()?, b.u16()?);
        let on = |bit: u16| flags >> bit & 1 != 0;
        let mut e = Element::new("sheetView");
        for (bit, name, usual) in [
            (0, "showFormulas", false),
            (1, "showGridLines", true),
            (2, "showRowColHeaders", true),
            (4, "showZeros", true),
            (6, "rightToLeft", false),
            (9, "tabSelected", false),
            (7, "showOutlineSymbols", true),
        ] {
            if on(bit) != usual {
                e.set_attr(name, if usual { "0" } else { "1" });
            }
        }
        if on(3) {
            // The next record says where, and takes this away again.
            e.set_attr("frozen", "1");
        }
        if on(11) {
            e.set_attr("view", "pageBreakPreview");
        }
        if row > 0 || col > 0 {
            e.set_attr("topLeftCell", &cell_name(row.into(), col.into()));
        }
        if !on(5) && color <= 64 {
            e.set_attr("defaultGridColor", "0");
            e.set_attr("colorId", &color.to_string());
        }
        b.skip(2);
        if let (Some(preview), Some(normal)) = (b.u16(), b.u16()) {
            for (name, scale) in [
                ("zoomScaleSheetLayoutView", preview),
                ("zoomScaleNormal", normal),
            ] {
                if (10..=400).contains(&scale) {
                    e.set_attr(name, &scale.to_string());
                }
            }
        }
        self.views.push(e);
        Some(())
    }

    fn read_columns(&mut self, record: Record<'_>) -> Option<()> {
        let mut b = record.bytes();
        let (first, last) = (b.u16()?, b.u16()?);
        let width = f64::from(b.u16()?) / 256.0;
        let look = b.u16()?;
        let flags = b.u16()?;
        // The last column stands for all that newer sheets have after it.
        let last = if last >= 255 {
            MAX_COLS
        } else {
            u32::from(last) + 1
        };
        let first = u32::from(first) + 1;
        if first <= last {
            let look = look.into();
            self.columns.push(column(first, last, width, look, flags));
        }
        Some(())
    }

    fn read_properties(&mut self, flags: u16) {
        let on = |bit: u16| flags >> bit & 1 != 0;
        self.is_dialog = on(4);
        if on(5) {
            self.outline.set_attr("applyStyles", "1");
        }
        for (bit, name) in [(6, "summaryBelow"), (7, "summaryRight")] {
            if !on(bit) {
                self.outline.set_attr(name, "0");
            }
        }
        self.fits_page = on(8);
        for (bit, name) in [(14, "transitionEvaluation"), (15, "transitionEntry")] {
            if on(bit) {
                self.properties.set_attr(name, "1");
            }
        }
        if !on(0) {
            self.page.shows_breaks = Some(false);
        }
    }
}
