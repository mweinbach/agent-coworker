//! One sheet of an .xlsb: its settings, and the order in which its parts are read.

use super::cells::SheetCells;
use super::globals::{Globals, read_password};
use super::lists::{Filters, read_table};
use super::newer::CellCharts;
use super::parts::Copier;
use super::records::{Record, Records, maybe_text, read_area, read_areas, read_formula, text};
use super::rules::Rules;
use crate::sheets::model::{MAX_COLS, MAX_ROWS, cell_name};
use crate::sheets::older::book::{Book, Sheet, SheetKind};
use crate::sheets::older::bytes::Bytes;
use crate::sheets::older::formula::{Formulas, Offsets, Version};
use crate::sheets::older::links::Link;
use crate::sheets::older::looks::{Color, Tone};
use crate::sheets::older::print::paper_flags;
use crate::sheets::older::rules::area_list;
use crate::sheets::older::settings::{Settings, column};
use crate::sheets::older::views::{Pane, pane_name};
use crate::sheets::package::Relationship;
use crate::sheets::xml::{Element, Node};

/// Records between two checks for whether the person has given up.
const RECORDS_PER_CHECK: usize = 1 << 16;

/// What the sheets of a workbook have in common while they are read.
pub struct Shared<'s, 'a> {
    pub globals: &'s Globals,
    pub copier: &'s mut Copier<'a>,
    /// The number of each cell format, which stays as it is.
    pub looks: &'s [u32],
    /// Cells that the workbook may still have.
    pub cells: &'s mut usize,
}

/// Everything about a sheet but its cells, rules, and filters.
#[derive(Default)]
struct Reader {
    own: Settings,
    ranges: Element,
    ignored: Element,
    objects: Element,
    controls: Element,
    /// The parts that the sheet names, with the elements that do so.
    parts: Vec<(&'static str, String)>,
    tables: Vec<String>,
    /// Whether page breaks that come now are between columns.
    is_across: bool,
}

/// Reads a sheet and adds it to the workbook. `name` and `state` are from the list of sheets.
pub fn read(
    part: &str,
    kind: SheetKind,
    name: &str,
    state: Option<&str>,
    shared: &mut Shared<'_, '_>,
    book: &mut Book,
) -> Result<(), String> {
    let globals = shared.globals;
    let content = shared.copier.package.bytes(part)?.unwrap_or_default();
    let connections = shared.copier.package.relationships(part)?;
    let mut sheet = Sheet::new(kind);
    sheet.links.reserve(&connections);
    let mut reader = Reader::default();
    let mut cells = SheetCells::new(globals);
    let mut rules = Rules::new(&globals.links, globals.looks.changes);
    let mut filters = Filters::default();
    let mut charts = CellCharts::default();
    let mut in_view = false;
    for (i, record) in Records::new(&content).enumerate() {
        if i % RECORDS_PER_CHECK == 0 {
            crate::progress::add(0)?;
        }
        if let Some(lost) = left_out(record.kind) {
            book.note(lost);
        }
        // A view that someone saved has settings of its own.
        match record.kind {
            423 => in_view = true,
            424 => in_view = false,
            _ => {}
        }
        if in_view {
            continue;
        }
        if matches!(record.kind, 0..=18 | 62 | 426..=428) {
            let _ = cells.read(record, &mut sheet.cells, shared.cells);
            continue;
        }
        let _ = reader.read(record, globals, &connections);
        let _ = rules.read(record);
        let _ = filters.read(record);
        let _ = charts.read(record, &globals.links);
    }
    cells.finish(&mut sheet.cells);
    if cells.is_cut {
        book.note("Only the first cells were read, because the workbook has too many.");
    }
    book.unread += cells.common.unread;
    if charts.unread > 0 {
        book.note("Some small charts in cells could not be read and are left out.");
    }
    if kind == SheetKind::Chart {
        let own = std::mem::take(&mut reader.own);
        own.write_chart(&mut sheet, book);
    } else {
        let own = std::mem::take(&mut reader.own);
        own.write(&mut sheet, shared.looks, book);
        let (filter, sorting) = filters.build(false, &mut book.looks);
        filter.into_iter().chain(sorting).for_each(|e| sheet.add(e));
        let mut more = Element::new("extLst");
        let bars = rules.write(&mut sheet, book);
        let own = bars.into_iter().chain(charts.into_extension());
        own.for_each(|e| more.push(e));
        sheet.add_list(more, false);
        let mut tables = Vec::new();
        for id in &reader.tables {
            let link = connections.iter().find(|c| c.id == *id && !c.external);
            let content = match link {
                Some(link) => shared.copier.package.bytes(&link.target)?,
                None => None,
            };
            let Some(content) = content else { continue };
            match read_table(&content, &globals.links, &mut book.looks) {
                Some(table) => tables.push(table),
                None => book.note("Some tables could not be read. Their cells stay."),
            }
        }
        book.add_tables(&mut sheet, tables);
    }
    reader.write(&mut sheet, &connections, shared, book)?;
    book.add_sheet(name, state, sheet);
    Ok(())
}

/// What the new workbook does not get, by the record that says it is there.
fn left_out(kind: u16) -> Option<&'static str> {
    Some(match kind {
        423 => "Views of sheets that people saved are left out.",
        495 => "Settings for combining ranges are left out.",
        500 => "The scenarios of sheets are left out. Their cells keep the values they have now.",
        554 => "Settings for publishing sheets as web pages are left out.",
        _ => return None,
    })
}

impl Reader {
    fn read(
        &mut self,
        record: Record<'_>,
        globals: &Globals,
        connections: &[Relationship],
    ) -> Option<()> {
        let mut b = record.bytes();
        let own = &mut self.own;
        match record.kind {
            147 => self.read_properties(&mut b)?,
            651 => {
                b.skip(2)?;
                self.read_tab(&mut b)?;
            }
            137 => self.read_view(&mut b)?,
            141 => {
                let is_selected = b.u16()? & 1 != 0;
                let scale = b.u32()?;
                let mut e = Element::new("sheetView");
                if is_selected {
                    e.set_attr("tabSelected", "1");
                }
                if (10..=400).contains(&scale) {
                    e.set_attr("zoomScale", &scale.to_string());
                }
                own.views.push(e);
            }
            151 => {
                let split = (b.f64()?, b.f64()?);
                let first = (b.u32()?, b.u32()?);
                let active = b.u32()?.min(3) as u16;
                let flags = b.u8()?;
                let is_fine = first.0 < MAX_ROWS && first.1 < MAX_COLS;
                let pane = Pane {
                    split,
                    first,
                    active,
                    is_frozen: flags & 1 != 0,
                };
                let view = own.views.last_mut().filter(|_| is_fine)?;
                view.children.insert(0, Node::Element(pane.element()));
            }
            152 => self.read_selection(&mut b)?,
            485 => {
                let width = b.u32()?;
                own.base_width = Some(b.u16()?);
                if width != u32::MAX {
                    own.usual_width = Some(f64::from(width) / 256.0);
                }
                let height = b.u16()?;
                let flags = b.u16()?;
                own.has_row_height = true;
                own.row_format
                    .set_attr("defaultRowHeight", &(f64::from(height) / 20.0).to_string());
                for (bit, name) in [
                    (0, "customHeight"),
                    (1, "zeroHeight"),
                    (2, "thickTop"),
                    (3, "thickBottom"),
                ] {
                    if flags >> bit & 1 != 0 {
                        own.row_format.set_attr(name, "1");
                    }
                }
                let levels = (u16::from(b.u8()?), u16::from(b.u8()?));
                own.levels = (levels.0 + 1, levels.1 + 1);
            }
            60 => self.read_columns(&mut b)?,
            176 => own.merges.push(read_area(&mut b)?),
            494 => {
                let area = read_area(&mut b)?;
                let id = maybe_text(&mut b)?.unwrap_or_default();
                let address = connections.iter().find(|c| c.id == id);
                let mut part = || Some(maybe_text(&mut b)?.filter(|t| !t.is_empty()));
                own.links.push(Link {
                    area,
                    address: address.map(|c| c.target.clone()),
                    place: part()?,
                    tip: part()?,
                    shown: part()?,
                });
            }
            476 => {
                for margin in &mut own.page.margins {
                    *margin = Some(b.f64()?);
                }
                own.page.header_margin = Some(b.f64()?);
                own.page.footer_margin = Some(b.f64()?);
            }
            477 => {
                let flags = b.u16()?;
                let on = |bit: u16| flags >> bit & 1 != 0;
                own.page.is_centered = (on(0), on(1));
                own.page.prints_headings = on(2);
                own.page.prints_grid = on(3);
            }
            478 => {
                let (paper, scale) = (b.u32()?, b.u32()?);
                let sharpness = (b.u32()?, b.u32()?);
                let copies = b.u32()?;
                let first = b.i32()?;
                let fits = (b.u32()?, b.u32()?);
                let flags = b.u16()?;
                let flags = sheet_flags(flags);
                self.set_paper((paper, scale), first, fits, flags, sharpness, copies);
            }
            652 => {
                let paper = b.u32()?;
                let sharpness = (b.u32()?, b.u32()?);
                let copies = b.u32()?;
                let first = b.i16()?.into();
                let flags = chart_flags(b.u16()?);
                self.set_paper((paper, 100), first, (1, 1), flags, sharpness, copies);
            }
            479 => {
                let flags = b.u16()?;
                let page = &mut own.page;
                page.has_even = flags & 1 != 0;
                page.has_first = flags & 2 != 0;
                page.keeps_size = flags & 4 == 0;
                page.ignores_margins = flags & 8 == 0;
                for text in &mut page.texts {
                    *text = maybe_text(&mut b)?.unwrap_or_default();
                }
            }
            396 => {
                let (place, from, to) = (b.u32()?, b.u32()?, b.u32()?);
                let is_own = b.u32()? != 0;
                let list = &mut own.page.breaks[usize::from(self.is_across)];
                list.push((place, Some((from, to)), is_own));
            }
            392 => self.is_across = false,
            394 => self.is_across = true,
            535 | 678 => {
                let password = if record.kind == 535 {
                    b.u16()?.into()
                } else {
                    b.u32()?
                };
                self.read_protection(&mut b)?;
                let e = &mut self.own.protection;
                if record.kind == 678 {
                    read_password(&mut b, password, "", e)?;
                } else if password != 0 {
                    e.set_attr("password", &format!("{password:04X}"));
                }
            }
            669 => {
                let password = b.u16()?;
                let (content, objects) = (b.u32()? != 0, b.u32()? != 0);
                own.is_protected = content;
                if password != 0 {
                    own.protection
                        .set_attr("password", &format!("{password:04X}"));
                }
                if objects {
                    own.protection.set_attr("objects", "1");
                }
            }
            536 | 680 => self.read_range(&mut b, record.kind == 680)?,
            649 => {
                let flags = b.u32()?;
                let areas = read_areas(&mut b)?;
                let mut e = Element::new("ignoredError").with("sqref", area_list(&areas));
                for (bit, name) in [
                    (0, "evalError"),
                    (1, "emptyCellReference"),
                    (2, "numberStoredAsText"),
                    (3, "formulaRange"),
                    (4, "formula"),
                    (5, "twoDigitTextYear"),
                    (6, "unlockedFormula"),
                    (7, "listDataValidation"),
                    (8, "calculatedColumn"),
                ] {
                    if flags >> bit & 1 != 0 {
                        e.set_attr(name, "1");
                    }
                }
                if !areas.is_empty() {
                    self.ignored.push(e);
                }
            }
            550 => self.parts.push(("drawing", text(&mut b)?)),
            551 => self.parts.push(("legacyDrawing", text(&mut b)?)),
            552 => self.parts.push(("legacyDrawingHF", text(&mut b)?)),
            562 => self.parts.push(("picture", text(&mut b)?)),
            661 => self.tables.push(text(&mut b)?),
            639 => self.read_object(&mut b, globals)?,
            644 => {
                let shape = b.u32()?;
                let id = text(&mut b)?;
                let e = Element::new("control")
                    .with("shapeId", shape)
                    .with("r:id", id)
                    .with("name", text(&mut b)?);
                self.controls.push(e);
            }
            _ => return None,
        }
        Some(())
    }

    fn read_properties(&mut self, b: &mut Bytes<'_>) -> Option<()> {
        let (low, high) = (b.u16()?, b.u8()?);
        let flags = u32::from(low) | u32::from(high) << 16;
        let on = |bit: u32| flags >> bit & 1 != 0;
        let own = &mut self.own;
        own.is_dialog = on(4);
        own.fits_page = on(8);
        if !on(0) {
            own.page.shows_breaks = Some(false);
        }
        for (bit, name, usual) in [
            (5, "applyStyles", false),
            (6, "summaryBelow", true),
            (7, "summaryRight", true),
            (10, "showOutlineSymbols", true),
        ] {
            if on(bit) != usual {
                own.outline.set_attr(name, if usual { "0" } else { "1" });
            }
        }
        for (bit, name, usual) in [
            (3, "published", true),
            (12, "syncHorizontal", false),
            (13, "syncVertical", false),
            (14, "transitionEvaluation", false),
            (15, "transitionEntry", false),
            (16, "filterMode", false),
            (17, "enableFormatConditionsCalculation", true),
        ] {
            if on(bit) != usual {
                own.properties.set_attr(name, if usual { "0" } else { "1" });
            }
        }
        let color = Color::read(b)?;
        self.add_tab(color);
        let (row, col) = (b.u32()?, b.u32()?);
        if (on(12) || on(13)) && row < MAX_ROWS && col < MAX_COLS {
            let cell = cell_name(row, col);
            self.own.properties.set_attr("syncRef", &cell);
        }
        self.read_code_name(b)
    }

    /// The color of the tab and the name in macros of a chart sheet.
    fn read_tab(&mut self, b: &mut Bytes<'_>) -> Option<()> {
        let color = Color::read(b)?;
        self.add_tab(color);
        self.read_code_name(b)
    }

    fn add_tab(&mut self, color: Color) {
        if color.tone != Tone::Auto {
            self.own.properties.push(color.element("tabColor"));
        }
    }

    fn read_code_name(&mut self, b: &mut Bytes<'_>) -> Option<()> {
        if let Some(name) = maybe_text(b)?.filter(|n| !n.is_empty()) {
            self.own.properties.set_attr("codeName", &name);
        }
        Some(())
    }

    fn read_view(&mut self, b: &mut Bytes<'_>) -> Option<()> {
        let flags = b.u16()?;
        let kind = b.u32()?;
        let (row, col) = (b.u32()?, b.u32()?);
        let color = b.u8()?;
        b.skip(3)?;
        let on = |bit: u16| flags >> bit & 1 != 0;
        let mut e = Element::new("sheetView");
        for (bit, name, usual) in [
            (0, "windowProtection", false),
            (1, "showFormulas", false),
            (2, "showGridLines", true),
            (3, "showRowColHeaders", true),
            (4, "showZeros", true),
            (5, "rightToLeft", false),
            (6, "tabSelected", false),
            (7, "showRuler", true),
            (8, "showOutlineSymbols", true),
            (10, "showWhiteSpace", true),
        ] {
            if on(bit) != usual {
                e.set_attr(name, if usual { "0" } else { "1" });
            }
        }
        match kind {
            1 => e.set_attr("view", "pageBreakPreview"),
            2 => e.set_attr("view", "pageLayout"),
            _ => {}
        }
        if (row > 0 || col > 0) && row < MAX_ROWS && col < MAX_COLS {
            e.set_attr("topLeftCell", &cell_name(row, col));
        }
        if !on(9) && color <= 64 {
            e.set_attr("defaultGridColor", "0");
            e.set_attr("colorId", &color.to_string());
        }
        for name in [
            "zoomScale",
            "zoomScaleNormal",
            "zoomScaleSheetLayoutView",
            "zoomScalePageLayoutView",
        ] {
            let scale = b.u16()?;
            if (10..=400).contains(&scale) {
                e.set_attr(name, &scale.to_string());
            }
        }
        self.own.views.push(e);
        Some(())
    }

    fn read_selection(&mut self, b: &mut Bytes<'_>) -> Option<()> {
        let pane = b.u32()?;
        let (row, col) = (b.u32()?, b.u32()?);
        let active = b.u32()?;
        let areas = read_areas(b)?;
        let view = self.own.views.last_mut()?;
        let is_fine = !areas.is_empty() && row < MAX_ROWS && col < MAX_COLS;
        if !is_fine || view.all("selection").count() >= 4 {
            return None;
        }
        let mut e = Element::new("selection");
        if let Some(name) = pane_name(pane).filter(|n| *n != "topLeft") {
            e.set_attr("pane", name);
        }
        e.set_attr("activeCell", &cell_name(row, col));
        if active > 0 && (active as usize) < areas.len() {
            e.set_attr("activeCellId", &active.to_string());
        }
        e.set_attr("sqref", &area_list(&areas));
        view.push(e);
        Some(())
    }

    fn read_columns(&mut self, b: &mut Bytes<'_>) -> Option<()> {
        let (first, last) = (b.u32()?, b.u32()?.min(MAX_COLS - 1));
        let width = f64::from(b.u32()?) / 256.0;
        let look = b.u32()?;
        let flags = b.u16()?;
        if first > last {
            return None;
        }
        self.own
            .columns
            .push(column(first + 1, last + 1, width, look, flags));
        Some(())
    }

    fn read_protection(&mut self, b: &mut Bytes<'_>) -> Option<()> {
        // What people may do, except for the first, which turns the protection on.
        self.own.is_protected = b.u32()? != 0;
        for (name, usual) in [
            ("objects", true),
            ("scenarios", true),
            ("formatCells", false),
            ("formatColumns", false),
            ("formatRows", false),
            ("insertColumns", false),
            ("insertRows", false),
            ("insertHyperlinks", false),
            ("deleteColumns", false),
            ("deleteRows", false),
            ("selectLockedCells", true),
            ("sort", false),
            ("autoFilter", false),
            ("pivotTables", false),
            ("selectUnlockedCells", true),
        ] {
            let is_allowed = b.u32()? != 0;
            // The new workbook says what is locked instead.
            if is_allowed != usual {
                let value = if is_allowed { "0" } else { "1" };
                self.own.protection.set_attr(name, value);
            }
        }
        Some(())
    }

    fn read_range(&mut self, b: &mut Bytes<'_>, is_scrambled: bool) -> Option<()> {
        let password = if is_scrambled {
            b.u32()?
        } else {
            b.u16()?.into()
        };
        let areas = read_areas(b)?;
        let mut e = Element::new("protectedRange");
        let (title, people) = (text(b)?, maybe_text(b)?);
        if is_scrambled {
            read_password(b, password, "", &mut e)?;
        } else if password != 0 {
            e.set_attr("password", &format!("{password:04X}"));
        }
        e.set_attr("sqref", &area_list(&areas));
        e.set_attr("name", &title);
        if let Some(people) = people.filter(|p| !p.is_empty()) {
            e.set_attr("securityDescriptor", &people);
        }
        if !areas.is_empty() {
            self.ranges.push(e);
        }
        Some(())
    }

    fn read_object(&mut self, b: &mut Bytes<'_>, globals: &Globals) -> Option<()> {
        let aspect = b.u32()?;
        let update = b.u32()?;
        let shape = b.u32()?;
        let flags = b.u16()?;
        let mut e = Element::new("oleObject").with("progId", text(b)?);
        if aspect == 4 {
            e.set_attr("dvAspect", "DVASPECT_ICON");
        }
        if flags & 1 != 0 {
            let formulas = Formulas {
                version: Version::Xlsb,
                names: &globals.links,
            };
            let link = formulas.text(read_formula(b)?, (0, 0), Offsets::Marked)?;
            e.set_attr("link", &link);
            let update = if update == 1 {
                "OLEUPDATE_ALWAYS"
            } else {
                "OLEUPDATE_ONCALL"
            };
            e.set_attr("oleUpdate", update);
        }
        if flags & 2 != 0 {
            e.set_attr("autoLoad", "1");
        }
        e.set_attr("shapeId", &shape.to_string());
        if flags & 1 == 0 {
            e.set_attr("r:id", &text(b)?);
        }
        self.objects.push(e);
        Some(())
    }

    fn set_paper(
        &mut self,
        (paper, scale): (u32, u32),
        first: i32,
        fits: (u32, u32),
        flags: u16,
        sharpness: (u32, u32),
        copies: u32,
    ) {
        let small = |n: u32| u16::try_from(n).unwrap_or(0);
        self.own.page.setup = Some(paper_flags(
            small(paper),
            small(scale),
            first.clamp(i16::MIN.into(), i16::MAX.into()) as i16,
            (small(fits.0), small(fits.1)),
            flags,
            (small(sharpness.0), small(sharpness.1)),
            small(copies),
        ));
    }

    /// Adds everything that has a part of its own, which is copied as it is.
    fn write(
        self,
        sheet: &mut Sheet,
        connections: &[Relationship],
        shared: &mut Shared<'_, '_>,
        book: &mut Book,
    ) -> Result<(), String> {
        for (name, mut list) in [
            ("protectedRanges", self.ranges),
            ("ignoredErrors", self.ignored),
        ] {
            list.name = name.into();
            sheet.add_list(list, false);
        }
        let mut has_boxes = false;
        for (name, id) in self.parts {
            if shared.copier.connect(sheet, connections, &id, book)? {
                has_boxes |= name == "legacyDrawing";
                sheet.add(Element::new(name).with("r:id", id));
            }
        }
        for (name, list) in [("oleObjects", self.objects), ("controls", self.controls)] {
            let mut kept = Element::new(name);
            for item in list.elements() {
                let is_whole = match item.attr("r:id") {
                    Some(id) => shared.copier.connect(sheet, connections, &id, book)?,
                    None => true,
                };
                if is_whole && has_boxes {
                    kept.push(item.clone());
                }
            }
            sheet.add_list(kept, false);
        }
        for link in connections {
            match link.kind.as_str() {
                "comments" => {
                    let content = shared.copier.package.bytes(&link.target)?;
                    let notes = shared.globals.read_notes(&content.unwrap_or_default());
                    book.add_notes(sheet, notes, !has_boxes);
                }
                // The settings of form controls, and answers to notes.
                "ctrlProp" | "threadedComment" => {
                    shared.copier.connect(sheet, connections, &link.id, book)?;
                }
                "pivotTable" => {
                    book.note("Pivot tables are now ordinary cells with the values they had.");
                }
                "queryTable" => {
                    book.note(
                        "Cells with data from outside keep their values, but cannot be refreshed.",
                    );
                }
                "slicer" | "timeline" => book.note("Slicers and timelines are left out."),
                _ => {}
            }
        }
        Ok(())
    }
}

/// The flags of the paper in the places where an .xls has them.
fn sheet_flags(flags: u16) -> u16 {
    let bit = |from: u16, to: u16| (flags >> from & 1) << to;
    let same = flags & 0b1111_1001;
    let is_upright = (bit(1, 1)) ^ 2;
    same | is_upright | bit(8, 9) | (flags >> 9 & 3) << 10
}

fn chart_flags(flags: u16) -> u16 {
    let bit = |from: u16, to: u16| (flags >> from & 1) << to;
    let is_upright = bit(0, 1) ^ 2;
    is_upright | bit(2, 3) | bit(3, 6) | bit(4, 7) | bit(5, 4)
}
