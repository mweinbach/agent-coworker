//! Choosing which rows of a table are shown, by the values in one of its columns.

use super::Editor;
use crate::sheets::filter::{self, Rule};
use crate::sheets::formula::token::same_name;
use crate::sheets::model::Workbook;
use crate::sheets::pivot::change::Label;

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
        let mut others = table.filter_rules.iter().filter(|r| r.0 as usize != at);
        if let Some((other, _)) = others.find(|r| r.1 == Rule::Other) {
            let name = table.columns.get(*other as usize).cloned();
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
            let text = filter::shown(book, cell);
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
            } else if let Some(mut date) = filter::date_of(book, cell) {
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
        let rule = (!labels.is_empty() && !is_all).then_some(Rule::Values {
            values: texts,
            dates,
            has_blanks: blank,
        });
        self.filter_table_column(book, sheet, table, at, rule)
    }
}
