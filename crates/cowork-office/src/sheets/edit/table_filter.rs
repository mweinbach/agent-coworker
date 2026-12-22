//! Choosing which rows of a table are shown, by the values in one of its columns.

use super::Editor;
use crate::sheets::formula::token::same_name;
use crate::sheets::model::Workbook;
use crate::sheets::pivot::change::Label;
use crate::sheets::table_filter::{self, ColumnRule};

const BLANK: &str = "(blank)";
/// Values that a message lists.
const MOST_NAMED: usize = 40;

impl Editor<'_> {
    /// Shows only the rows with one of these values in a column, or all without any. The filters of
    /// the other columns stay.
    pub fn filter_table(
        &mut self,
        book: &Workbook,
        table: &str,
        column: &str,
        labels: &[Label],
    ) -> Result<(), String> {
        let sheets = book.sheets.iter().enumerate();
        let mut tables = sheets.flat_map(|(i, s)| s.tables.iter().map(move |t| (i, t)));
        let found = tables.find(|(_, t)| same_name(&t.name, table));
        let (sheet, table) = found.ok_or_else(|| format!("There is no table \"{table}\"."))?;
        let own = &book.sheets[sheet];
        let at = table.columns.iter().position(|c| same_name(c, column));
        let at = at.ok_or_else(|| format!("The table has no column \"{column}\"."))?;
        let Some(data) = table.data_area() else {
            return Err("The table has no rows.".into());
        };
        let is_hard =
            |f: &table_filter::ColumnFilter| f.column != at && f.rule == ColumnRule::Other;
        if let Some(other) = table.filters.iter().find(|f| is_hard(f)) {
            let name = table.columns.get(other.column).cloned();
            return Err(format!(
                "The column \"{}\" has a filter that only Excel can work out. Remove that one in Excel first.",
                name.unwrap_or_default()
            ));
        }
        let col = data.left + at as u32;
        let mut wanted: Vec<(String, bool)> = labels
            .iter()
            .map(|l| (l.text().trim().to_lowercase(), false))
            .collect();
        let (mut texts, mut dates, mut blank) = (Vec::new(), Vec::new(), false);
        let mut seen = std::collections::HashSet::new();
        let mut is_all = true;
        for row in data.top..=data.bottom {
            let cell = own.cell(row, col);
            let text = table_filter::shown(book, cell);
            if !seen.insert(text.to_lowercase()) {
                continue;
            }
            let name = if text.is_empty() { BLANK } else { &text };
            let lower = name.to_lowercase();
            let Some(known) = wanted.iter_mut().find(|w| w.0 == lower) else {
                is_all = false;
                continue;
            };
            known.1 = true;
            if text.is_empty() {
                blank = true;
            } else if let Some(mut date) = table_filter::date_of(book, cell) {
                if date[3..].iter().all(|part| *part == 0) {
                    date.truncate(3);
                }
                dates.push(date);
            } else {
                texts.push(text);
            }
        }
        if let Some((name, _)) = wanted.iter().find(|w| !w.1) {
            let known: Vec<String> = seen
                .iter()
                .take(MOST_NAMED)
                .map(|n| format!("\"{n}\""))
                .collect();
            return Err(format!(
                "\"{column}\" has no value \"{name}\". It has {}.",
                known.join(", ")
            ));
        }
        let mut doc = self.document(&table.part)?;
        let prefix = doc.root.prefix().to_owned();
        if doc.root.child("autoFilter").is_none() {
            let mut area = table.area;
            area.bottom -= table.totals_rows;
            let filter = super::element(&prefix, "autoFilter").with("ref", area);
            doc.root
                .insert_ordered(filter, &["autoFilter", "sortState", "tableColumns"]);
        }
        if let Some(filter) = doc.root.child_mut("autoFilter") {
            filter.retain_elements(|e| e.index("colId") != Some(at));
            if !labels.is_empty() && !is_all {
                let new = table_filter::write(&prefix, at, &texts, &dates, blank);
                let mut columns: Vec<_> = filter.elements().cloned().collect();
                let after =
                    |e: &crate::sheets::xml::Element| e.index("colId").is_none_or(|c| c > at);
                let place = columns.iter().position(after).unwrap_or(columns.len());
                columns.insert(place, new);
                filter.children.clear();
                columns.into_iter().for_each(|e| filter.push(e));
            }
        }
        let mut now = table.clone();
        now.filters = table_filter::read(&doc.root, table.area);
        self.file.package.set(&table.part, doc.to_xml());
        self.tables.remove(&sheet);
        let shown = table_filter::passing(book, own, &now, None);
        for (row, is_shown) in (data.top..=data.bottom).zip(shown) {
            let is_hidden = own.rows.get(row).is_some_and(|r| r.hidden);
            if is_hidden != is_shown {
                continue;
            }
            let row = &mut self.xml_mut(sheet)?.row_mut(row).element;
            if is_shown {
                row.remove_attr("hidden");
            } else {
                row.set_attr("hidden", "1");
            }
        }
        // Totals leave out the rows a filter hides.
        self.touch(sheet, table.area);
        Ok(())
    }
}
