//! Edits to tables. Rows and columns count from 1, and columns are those of the table's grid, so a
//! merged cell answers to every row and column it covers.

use crate::docs::content::Table;
use crate::docs::styles::StyleKind;
use crate::docs::xml::{NodeId, escape};

use super::blocks::paragraphs_in;
use super::format::{self, CELL, TABLE};
use super::spec::{Align, BorderSpec, CellFormat, CellSpec, CellText, Run};
use super::{At, Editor};

/// The row and position in the row of the cell that covers a place.
fn cell_at(table: &Table, row: usize, column: usize) -> Result<(usize, usize), String> {
    let columns = table.grid.len();
    let outside = || {
        format!(
            "There is no cell at row {row}, column {column}: the table has {} rows and {columns} columns, counted from 1.",
            table.rows.len()
        )
    };
    let mut r = row.checked_sub(1).ok_or_else(outside)?;
    let column = column.checked_sub(1).ok_or_else(outside)?;
    loop {
        let cells = &table.rows.get(r).ok_or_else(outside)?.cells;
        let index = cells
            .iter()
            .position(|c| (c.column..c.column + c.span).contains(&column))
            .ok_or_else(outside)?;
        if cells[index].rows > 0 || r == 0 {
            return Ok((r, index));
        }
        r -= 1;
    }
}

impl Editor {
    fn cell_node(&self, at: &At, row: usize, column: usize) -> Result<NodeId, String> {
        let table = self.read_table(at);
        let (row, index) = cell_at(&table, row, column)?;
        Ok(table.rows[row].cells[index].node)
    }

    pub(super) fn set_cells(&mut self, at: &At, cells: &[CellText]) -> Result<(), String> {
        for cell in cells {
            let node = self.cell_node(at, cell.row, cell.column)?;
            let paras = paragraphs_in(self.docx.xml(&at.part), node);
            let Some((first, rest)) = paras.split_first() else {
                return Err(format!(
                    "The cell at row {}, column {} holds no text.",
                    cell.row, cell.column
                ));
            };
            let first = At {
                part: at.part.clone(),
                node: *first,
            };
            if cell.runs.is_empty() {
                self.set_text(&first, cell.text.as_deref().unwrap_or_default())?;
            } else {
                self.set_runs(&first, &cell.runs)?;
            }
            self.delete(&at.part, rest)?;
        }
        Ok(())
    }

    /// The first paragraph's settings and first run's look in a cell, for a new cell beside it.
    fn cell_like(
        &mut self,
        at: &At,
        cell: NodeId,
        grid: &[i64],
        spec: &CellSpec,
        body_look: bool,
    ) -> Result<NodeId, String> {
        let xml = self.docx.xml_mut(&at.part);
        let para = xml.child(cell, "p");
        let run = para.and_then(|p| xml.child(p, "r"));
        let ppr = para.and_then(|p| xml.child(p, "pPr"));
        let ppr = ppr.map(|p| xml.clone_subtree(p)).transpose()?;
        if let Some(ppr) = ppr {
            for tag in ["sectPr", "pPrChange", "rPr"] {
                xml.remove_all(ppr, tag);
            }
        }
        let rpr = run.and_then(|r| xml.child(r, "rPr"));
        let rpr = rpr.map(|r| xml.clone_subtree(r)).transpose()?;
        let tcpr = xml.child(cell, "tcPr");
        let tcpr = tcpr.map(|t| xml.clone_subtree(t)).transpose()?;
        let new = self.cell(&at.part, grid, &CellSpec::default(), None)?;
        let xml = self.docx.xml_mut(&at.part);
        if let (Some(old), Some(own)) = (tcpr, xml.child(new, "tcPr")) {
            for child in xml.elements(old).collect::<Vec<_>>() {
                let skip = matches!(
                    xml.tag(child),
                    "tcW"
                        | "gridSpan"
                        | "vMerge"
                        | "hMerge"
                        | "cellIns"
                        | "cellDel"
                        | "tcPrChange"
                        | "cnfStyle"
                ) || (body_look && xml.is(child, "shd"));
                if !skip {
                    xml.put(own, child, CELL);
                }
            }
        }
        let Some(target) = xml.child(new, "p") else {
            return Err("The new cell is damaged.".into());
        };
        if let Some(ppr) = ppr {
            xml.insert(target, 0, ppr);
        }
        if let Some(rpr) = rpr.filter(|_| !body_look) {
            // Left on the paragraph mark, new text picks it up.
            for tag in ["rPrChange", "ins", "del", "rStyle"] {
                xml.remove_all(rpr, tag);
            }
            let ppr = xml.ensure_first(target, "pPr")?;
            xml.put(ppr, rpr, format::PARA);
        }
        self.fill(&at.part, target, &spec.runs)?;
        self.format_cell(&at.part, new, &spec.format)?;
        Ok(new)
    }

    pub(super) fn insert_rows(
        &mut self,
        at: &At,
        after: usize,
        rows: &[Vec<CellSpec>],
        count: Option<usize>,
    ) -> Result<usize, String> {
        let table = self.read_table(at);
        let total = table.rows.len();
        if after > total {
            return Err(format!(
                "There is no row {after}: the table has {total} rows."
            ));
        }
        let count = count.unwrap_or(rows.len().max(1)).max(rows.len());
        if count == 0 || count > 2000 {
            return Err("Insert 1 to 2000 rows at a time.".into());
        }
        // Copy the look of the row above, or of a body row when that is the heading.
        let above = after.checked_sub(1);
        let model = match above {
            Some(r) if !table.rows[r].header || total == after => r,
            _ => after.min(total - 1),
        };
        let from_header = table.rows[model].header;
        let grid: Vec<i64> = self.grid(&table, at);
        let mut last = above.map(|r| table.rows[r].node);
        for index in 0..count {
            let blank = Vec::new();
            let specs = rows.get(index).unwrap_or(&blank);
            let source = &table.rows[model];
            if specs.len() > source.cells.len() {
                return Err(format!(
                    "Row {} has {} cells, but this table's rows have {}.",
                    index + 1,
                    specs.len(),
                    source.cells.len()
                ));
            }
            let xml = self.docx.xml_mut(&at.part);
            let row = xml.fragment("<w:tr/>")?;
            if let Some(props) = xml.child(source.node, "trPr") {
                let props = xml.clone_subtree(props)?;
                for tag in ["tblHeader", "ins", "del", "trPrChange", "cnfStyle"] {
                    xml.remove_all(props, tag);
                }
                xml.append(row, props);
            }
            for (position, cell) in source.cells.iter().enumerate() {
                let blank = CellSpec::default();
                let spec = specs.get(position).unwrap_or(&blank);
                let widths = &grid[cell.column..(cell.column + cell.span).min(grid.len())];
                let new = self.cell_like(at, cell.node, widths, spec, from_header)?;
                // A merge that runs past the insertion point covers the new row too.
                let covered = after < total && after > 0 && {
                    let below = &table.rows[after].cells;
                    below.iter().any(|c| c.column == cell.column && c.rows == 0)
                };
                let xml = self.docx.xml_mut(&at.part);
                if covered {
                    let props = xml.ensure_first(new, "tcPr")?;
                    format::put(xml, props, "<w:vMerge/>", CELL)?;
                }
                xml.append(row, new);
            }
            let xml = self.docx.xml_mut(&at.part);
            match last {
                Some(last) => xml.insert_after(last, row),
                None => xml.insert_before(table.rows[0].node, row),
            }
            last = Some(row);
            if self.track {
                self.mark_new(&At {
                    part: at.part.clone(),
                    node: row,
                })?;
            }
        }
        self.name_blocks(&at.part);
        Ok(count)
    }

    pub(super) fn delete_rows(&mut self, at: &At, row: usize, count: usize) -> Result<(), String> {
        let table = self.read_table(at);
        let total = table.rows.len();
        if row == 0 || count == 0 || row + count - 1 > total {
            return Err(format!(
                "There are no rows {row} to {}: the table has {total} rows.",
                row + count.max(1) - 1
            ));
        }
        let gone = row - 1..row - 1 + count;
        if gone.len() == total {
            return self.delete(&at.part, &[at.node]);
        }
        if self.track {
            for r in gone {
                for cell in &table.rows[r].cells {
                    let paras = paragraphs_in(self.docx.xml(&at.part), cell.node);
                    for node in paras {
                        let inner = At {
                            part: at.part.clone(),
                            node,
                        };
                        let end = self.para(&inner).text.len();
                        self.delete_range(&inner, 0, end)?;
                    }
                }
                self.mark_row(&at.part, table.rows[r].node, "del")?;
            }
            return Ok(());
        }
        // A merged cell that starts in a deleted row continues from the first row left.
        if let Some(below) = table.rows.get(gone.end) {
            for cell in below.cells.iter().filter(|c| c.rows == 0) {
                let owner = cell_at(&table, gone.end + 1, cell.column + 1)?;
                if gone.contains(&owner.0) {
                    let continues = table.rows.get(gone.end + 1).is_some_and(|r| {
                        r.cells
                            .iter()
                            .any(|c| c.column == cell.column && c.rows == 0)
                    });
                    let source = table.rows[owner.0].cells[owner.1].node;
                    let xml = self.docx.xml_mut(&at.part);
                    let props = xml.ensure_first(cell.node, "tcPr")?;
                    if continues {
                        format::put(xml, props, r#"<w:vMerge w:val="restart"/>"#, CELL)?;
                    } else {
                        xml.remove_all(props, "vMerge");
                    }
                    self.move_content(&at.part, source, cell.node);
                }
            }
        }
        let xml = self.docx.xml_mut(&at.part);
        for r in gone {
            xml.detach(table.rows[r].node);
        }
        Ok(())
    }

    /// Replaces what is in one cell with what is in another.
    fn move_content(&mut self, part: &str, from: NodeId, to: NodeId) {
        let xml = self.docx.xml_mut(part);
        for child in xml.elements(to).collect::<Vec<_>>() {
            if !xml.is(child, "tcPr") {
                xml.detach(child);
            }
        }
        for child in xml.elements(from).collect::<Vec<_>>() {
            if !xml.is(child, "tcPr") {
                xml.append(to, child);
            }
        }
    }

    /// Column widths in twips, from the grid or shared out evenly.
    fn grid(&self, table: &Table, at: &At) -> Vec<i64> {
        let known: f32 = table.grid.iter().sum();
        let columns = table
            .rows
            .iter()
            .flat_map(|r| r.cells.last())
            .map(|c| c.column + c.span)
            .max()
            .unwrap_or(1)
            .max(table.grid.len());
        if table.grid.len() == columns && known > 1.0 {
            table
                .grid
                .iter()
                .map(|w| (w * 20.0).round() as i64)
                .collect()
        } else {
            vec![(self.table_room(at) * 20.0 / columns as f32).round() as i64; columns]
        }
    }

    /// Writes the grid and every cell's width.
    fn set_grid(&mut self, at: &At, grid: &[i64]) -> Result<(), String> {
        let table = self.read_table(at);
        let columns: String = grid
            .iter()
            .map(|w| format!(r#"<w:gridCol w:w="{w}"/>"#))
            .collect();
        let xml = self.docx.xml_mut(&at.part);
        let node = xml.fragment(&format!("<w:tblGrid>{columns}</w:tblGrid>"))?;
        match xml.child(at.node, "tblGrid") {
            Some(old) => xml.replace(old, node),
            None => match xml.child(at.node, "tblPr") {
                Some(props) => xml.insert_after(props, node),
                None => xml.insert(at.node, 0, node),
            },
        }
        for cell in table.rows.iter().flat_map(|r| &r.cells) {
            let end = (cell.column + cell.span).min(grid.len());
            let width: i64 = grid[cell.column.min(end)..end].iter().sum();
            let props = xml.ensure_first(cell.node, "tcPr")?;
            format::put(
                xml,
                props,
                &format!(r#"<w:tcW w:w="{width}" w:type="dxa"/>"#),
                CELL,
            )?;
        }
        self.set_table_width(at, grid.iter().sum())
    }

    pub(super) fn insert_columns(
        &mut self,
        at: &At,
        after: usize,
        columns: &[Vec<CellSpec>],
        count: Option<usize>,
    ) -> Result<usize, String> {
        let table = self.read_table(at);
        let mut grid = self.grid(&table, at);
        if after > grid.len() {
            return Err(format!(
                "There is no column {after}: the table has {} columns.",
                grid.len()
            ));
        }
        let count = count.unwrap_or(columns.len().max(1)).max(columns.len());
        if count == 0 || grid.len() + count > 63 {
            return Err("A table can have at most 63 columns.".into());
        }
        let total: i64 = grid.iter().sum();
        let new_width = grid[after.saturating_sub(1).min(grid.len() - 1)];
        for (row_index, row) in table.rows.iter().enumerate() {
            let across = row
                .cells
                .iter()
                .find(|c| c.column < after && c.column + c.span > after);
            if let Some(cell) = across {
                let xml = self.docx.xml_mut(&at.part);
                let props = xml.ensure_first(cell.node, "tcPr")?;
                format::put(
                    xml,
                    props,
                    &format!(r#"<w:gridSpan w:val="{}"/>"#, cell.span + count),
                    CELL,
                )?;
                continue;
            }
            let before = row.cells.iter().rfind(|c| c.column + c.span <= after);
            let Some(model) = before.or(row.cells.first()) else {
                continue;
            };
            let mut last = before.map(|c| c.node);
            for index in 0..count {
                let blank = CellSpec::default();
                let spec = columns
                    .get(index)
                    .and_then(|c| c.get(row_index))
                    .unwrap_or(&blank);
                let new = self.cell_like(at, model.node, &[new_width], spec, false)?;
                let xml = self.docx.xml_mut(&at.part);
                match last {
                    Some(last) => xml.insert_after(last, new),
                    None => xml.insert_before(model.node, new),
                }
                last = Some(new);
            }
        }
        for _ in 0..count {
            grid.insert(after, new_width);
        }
        // The table keeps its width, and the columns share it.
        let wide: i64 = grid.iter().sum();
        for width in &mut grid {
            *width = (*width * total / wide.max(1)).max(120);
        }
        self.set_grid(at, &grid)?;
        self.name_blocks(&at.part);
        Ok(count)
    }

    pub(super) fn delete_columns(
        &mut self,
        at: &At,
        column: usize,
        count: usize,
    ) -> Result<(), String> {
        let table = self.read_table(at);
        let mut grid = self.grid(&table, at);
        if column == 0 || count == 0 || column + count - 1 > grid.len() {
            return Err(format!(
                "There are no columns {column} to {}: the table has {} columns.",
                column + count.max(1) - 1,
                grid.len()
            ));
        }
        let gone = column - 1..column - 1 + count;
        if gone.len() == grid.len() {
            return self.delete(&at.part, &[at.node]);
        }
        let total: i64 = grid.iter().sum();
        for row in &table.rows {
            for cell in &row.cells {
                let covered = (cell.column..cell.column + cell.span)
                    .filter(|c| gone.contains(c))
                    .count();
                if covered == 0 {
                    continue;
                }
                let xml = self.docx.xml_mut(&at.part);
                if covered == cell.span {
                    xml.detach(cell.node);
                    continue;
                }
                let props = xml.ensure_first(cell.node, "tcPr")?;
                format::put(
                    xml,
                    props,
                    &format!(r#"<w:gridSpan w:val="{}"/>"#, cell.span - covered),
                    CELL,
                )?;
            }
            let xml = self.docx.xml_mut(&at.part);
            if xml.child(row.node, "tc").is_none() && xml.child(row.node, "sdt").is_none() {
                xml.detach(row.node);
            }
        }
        grid.drain(gone);
        let left: i64 = grid.iter().sum();
        for width in &mut grid {
            *width = *width * total / left.max(1);
        }
        self.set_grid(at, &grid)
    }

    #[expect(clippy::too_many_arguments, reason = "the fields of one operation")]
    pub(super) fn format_table(
        &mut self,
        at: &At,
        style: Option<&str>,
        widths: &[f32],
        align: Option<Align>,
        header: Option<bool>,
        banded: Option<bool>,
        border: Option<&BorderSpec>,
    ) -> Result<(), String> {
        let table = self.read_table(at);
        if !widths.is_empty() {
            let old = self.grid(&table, at);
            if widths.len() != old.len() {
                return Err(format!(
                    "\"widths\" has {} values, but the table has {} columns.",
                    widths.len(),
                    old.len()
                ));
            }
            let sum: f32 = widths.iter().map(|w| w.max(0.0)).sum();
            if !sum.is_finite() || sum <= 0.0 {
                return Err("\"widths\" must be positive numbers.".into());
            }
            let total = old.iter().sum::<i64>() as f32;
            let grid: Vec<i64> = widths
                .iter()
                .map(|w| ((w.max(0.0) / sum * total) as i64).max(120))
                .collect();
            self.set_grid(at, &grid)?;
            let props = self.table_props(at)?;
            let xml = self.docx.xml_mut(&at.part);
            format::put(xml, props, r#"<w:tblLayout w:type="fixed"/>"#, TABLE)?;
        }
        if let Some(style) = style {
            let id = self.style_id(style, StyleKind::Table)?;
            let props = self.table_props(at)?;
            let xml = self.docx.xml_mut(&at.part);
            format::put(
                xml,
                props,
                &format!(r#"<w:tblStyle w:val="{}"/>"#, escape(&id)),
                TABLE,
            )?;
            if xml.child(props, "tblLook").is_none() {
                format::put(
                    xml,
                    props,
                    r#"<w:tblLook w:val="0420" w:firstRow="1" w:lastRow="0" w:firstColumn="0" w:lastColumn="0" w:noHBand="0" w:noVBand="1"/>"#,
                    TABLE,
                )?;
            }
        }
        let props = self.table_props(at)?;
        if let Some(align) = align {
            let xml = self.docx.xml_mut(&at.part);
            format::align(xml, props, align, TABLE)?;
        }
        if let Some(border) = border {
            format::borders(
                self.docx.xml_mut(&at.part),
                props,
                "tblBorders",
                border,
                &["top", "left", "bottom", "right", "insideH", "insideV"],
                TABLE,
            )?;
        }
        for (name, mask, on) in [
            ("w:firstRow", 0x20, header),
            ("w:noHBand", 0x200, banded.map(|b| !b)),
        ] {
            let Some(on) = on else {
                continue;
            };
            let xml = self.docx.xml_mut(&at.part);
            let look = format::ensure(xml, props, "tblLook", TABLE)?;
            let bits = xml
                .attr(look, "val")
                .and_then(|v| u32::from_str_radix(&v, 16).ok());
            let bits = bits.unwrap_or(0x0400);
            let bits = if on { bits | mask } else { bits & !mask };
            xml.set_attr(look, "w:val", &format!("{bits:04X}"));
            xml.set_attr(look, name, if on { "1" } else { "0" });
        }
        if let (Some(on), Some(first)) = (header, table.rows.first()) {
            let xml = self.docx.xml_mut(&at.part);
            let props = match xml.child(first.node, "trPr") {
                Some(props) => props,
                None => xml.ensure_first(first.node, "trPr")?,
            };
            xml.remove_all(props, "tblHeader");
            if on {
                let node = xml.fragment("<w:tblHeader/>")?;
                xml.append(props, node);
            }
        }
        Ok(())
    }

    /// Formats the cells in a rectangle. Missing bounds mean the whole table.
    pub(super) fn format_cells(
        &mut self,
        at: &At,
        area: [Option<usize>; 4],
        f: &CellFormat,
    ) -> Result<usize, String> {
        let table = self.read_table(at);
        let [row, column, rows, columns] = area;
        let span = |from: Option<usize>, count: Option<usize>, total: usize, what: &str| {
            let first = from.unwrap_or(1);
            let count = count.unwrap_or(if from.is_some() { 1 } else { total });
            if first == 0 || count == 0 || first + count - 1 > total {
                return Err(format!("The table has {total} {what}, counted from 1."));
            }
            Ok(first - 1..first - 1 + count)
        };
        let rows = span(row, rows, table.rows.len(), "rows")?;
        let columns = span(column, columns, table.grid.len().max(1), "columns")?;
        let mut done = 0;
        for cell in table.rows[rows].iter().flat_map(|r| &r.cells) {
            if (cell.column..cell.column + cell.span).any(|c| columns.contains(&c)) {
                self.format_cell(&at.part, cell.node, f)?;
                done += 1;
            }
        }
        Ok(done)
    }

    pub(super) fn merge_cells(
        &mut self,
        at: &At,
        row: usize,
        column: usize,
        rows: usize,
        columns: usize,
    ) -> Result<(), String> {
        let table = self.read_table(at);
        if row == 0
            || column == 0
            || rows == 0
            || columns == 0
            || rows * columns < 2
            || row + rows - 1 > table.rows.len()
            || column + columns - 1 > table.grid.len()
        {
            return Err(format!(
                "Pick at least two cells inside the table's {} rows and {} columns.",
                table.rows.len(),
                table.grid.len()
            ));
        }
        let wanted = column - 1..column - 1 + columns;
        let mut keeper: Option<NodeId> = None;
        for r in row - 1..row - 1 + rows {
            let cells: Vec<_> = table.rows[r]
                .cells
                .iter()
                .filter(|c| c.column < wanted.end && c.column + c.span > wanted.start)
                .collect();
            let fits = cells.first().is_some_and(|c| c.column == wanted.start)
                && cells
                    .last()
                    .is_some_and(|c| c.column + c.span == wanted.end)
                && cells.iter().all(|c| c.rows == 1);
            if !fits {
                return Err(
                    "The area cuts through a cell that is already merged. Unmerge that cell first."
                        .into(),
                );
            }
            let first = cells[0].node;
            for cell in &cells {
                let into = keeper.unwrap_or(first);
                if cell.node == into {
                    continue;
                }
                let has_text = {
                    let xml = self.docx.xml(&at.part);
                    paragraphs_in(xml, cell.node).iter().any(|p| {
                        let inner = At {
                            part: at.part.clone(),
                            node: *p,
                        };
                        !self.para(&inner).text.is_empty()
                    })
                };
                let xml = self.docx.xml_mut(&at.part);
                if has_text {
                    for child in xml.elements(cell.node).collect::<Vec<_>>() {
                        if !xml.is(child, "tcPr") {
                            xml.append(into, child);
                        }
                    }
                }
                if cell.node != first {
                    xml.detach(cell.node);
                }
            }
            let xml = self.docx.xml_mut(&at.part);
            let props = xml.ensure_first(first, "tcPr")?;
            if columns > 1 {
                format::put(
                    xml,
                    props,
                    &format!(r#"<w:gridSpan w:val="{columns}"/>"#),
                    CELL,
                )?;
            }
            if rows > 1 {
                let value = if keeper.is_none() {
                    r#"<w:vMerge w:val="restart"/>"#
                } else {
                    "<w:vMerge/>"
                };
                format::put(xml, props, value, CELL)?;
            }
            self.close(&at.part, first)?;
            keeper.get_or_insert(first);
        }
        let grid = self.grid(&table, at);
        self.set_grid(at, &grid)
    }

    pub(super) fn unmerge_cells(
        &mut self,
        at: &At,
        row: usize,
        column: usize,
    ) -> Result<(), String> {
        let table = self.read_table(at);
        let (r, index) = cell_at(&table, row, column)?;
        let cell = &table.rows[r].cells[index];
        if cell.rows <= 1 && cell.span <= 1 {
            return Err(format!(
                "The cell at row {row}, column {column} is not merged."
            ));
        }
        let grid = self.grid(&table, at);
        let span = cell.column..cell.column + cell.span;
        for covered in &table.rows[r..(r + cell.rows).min(table.rows.len())] {
            let Some(part) = covered.cells.iter().find(|c| c.column == cell.column) else {
                continue;
            };
            let xml = self.docx.xml_mut(&at.part);
            let props = xml.ensure_first(part.node, "tcPr")?;
            xml.remove_all(props, "vMerge");
            xml.remove_all(props, "gridSpan");
            let mut last = part.node;
            for c in span.clone().skip(1) {
                let new =
                    self.cell_like(at, part.node, &grid[c..=c], &CellSpec::default(), false)?;
                self.docx.xml_mut(&at.part).insert_after(last, new);
                last = new;
            }
        }
        self.set_grid(at, &grid)?;
        self.name_blocks(&at.part);
        Ok(())
    }

    /// Replaces a paragraph's text with formatted text.
    pub(super) fn set_runs(&mut self, at: &At, runs: &[Run]) -> Result<(), String> {
        let end = self.para(at).text.len();
        self.delete_range(at, 0, end)?;
        self.insert_runs(at, 0, runs)
    }
}
