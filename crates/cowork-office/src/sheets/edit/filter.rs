//! The filters of sheets and tables.

use std::collections::HashSet;

use serde::Deserialize;

use super::cells::column_index;
use super::objects::absolute;
use super::ops::Column;
use super::{Editor, element};
use crate::sheets::filter::{MAX_VALUES, Rule, read_columns, read_date};
use crate::sheets::model::{Area, Rgb, Table, Workbook, col_name};
use crate::sheets::pivot::filter::Period;
use crate::sheets::sheet_xml::ORDER;
use crate::sheets::styles::hex;
use crate::sheets::xml::{Element, Node};

/// What one column of a filter shows. Without anything but the column it shows all.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ColumnFilter {
    column: Column,
    #[serde(default)]
    values: Vec<String>,
    #[serde(default)]
    dates: Vec<String>,
    #[serde(default)]
    blanks: bool,
    #[serde(default, rename = "where")]
    conditions: Vec<String>,
    #[serde(default)]
    any: bool,
    top: Option<u32>,
    bottom: Option<u32>,
    #[serde(default)]
    percent: bool,
    fill: Option<String>,
    font_color: Option<String>,
    average: Option<String>,
    period: Option<String>,
    hide_button: Option<bool>,
}

fn color(text: &str) -> Result<Option<Rgb>, String> {
    if text == "none" {
        return Ok(None);
    }
    let color = hex(text).ok_or_else(|| {
        format!("\"{text}\" is not a color. Write it such as \"#FFFF00\", or \"none\".")
    })?;
    Ok(Some(color))
}

impl ColumnFilter {
    fn rule(&self) -> Result<Option<Rule>, String> {
        let mut rules = Vec::new();
        if !self.values.is_empty() || !self.dates.is_empty() || self.blanks {
            if self.values.len() + self.dates.len() > MAX_VALUES {
                return Err(format!("A filter can list at most {MAX_VALUES} values."));
            }
            let dates = self.dates.iter().map(|text| {
                read_date(text).ok_or_else(|| {
                    format!("\"{text}\" is not a date. Write 2024, 2024-05, or 2024-05-17.")
                })
            });
            rules.push(Rule::Values {
                values: self.values.iter().map(|v| v.trim().to_owned()).collect(),
                dates: dates.collect::<Result<_, _>>()?,
                has_blanks: self.blanks,
            });
        }
        if !self.conditions.is_empty() {
            if self.conditions.len() > 2 {
                return Err("A column can have at most two conditions in \"where\".".into());
            }
            if self.conditions.iter().any(|c| c.chars().count() > 255) {
                return Err("A condition has at most 255 characters.".into());
            }
            rules.push(Rule::Conditions(self.conditions.clone(), self.any));
        }
        for (count, is_top) in [(self.top, true), (self.bottom, false)] {
            let Some(count) = count else { continue };
            let most = if self.percent { 100 } else { 1_000_000 };
            if !(1..=most).contains(&count) {
                return Err(format!("\"top\" and \"bottom\" are between 1 and {most}."));
            }
            rules.push(Rule::Top {
                count,
                is_top,
                is_percent: self.percent,
            });
        }
        if let Some(text) = &self.fill {
            rules.push(Rule::Fill(color(text)?));
        }
        if let Some(text) = &self.font_color {
            rules.push(Rule::FontColor(color(text)?));
        }
        if let Some(side) = &self.average {
            let is_above = match side.as_str() {
                "above" => true,
                "below" => false,
                _ => return Err("\"average\" is \"above\" or \"below\".".into()),
            };
            rules.push(Rule::Average { is_above });
        }
        if let Some(name) = &self.period {
            let period = Period::all().find(|p| p.op_name() == name).ok_or_else(|| {
                let names: Vec<&str> = Period::all().map(Period::op_name).collect();
                format!(
                    "There is no period \"{name}\". Use one of: {}.",
                    names.join(", ")
                )
            })?;
            rules.push(Rule::Period(period));
        }
        if rules.len() > 1 {
            return Err("A column of a filter has one kind of rule. Give only one.".into());
        }
        Ok(rules.pop())
    }
}

/// Where a filter is kept: with the sheet, or in the part of a table.
enum Place {
    Sheet,
    Table(String),
}

impl Editor<'_> {
    /// Changes what a filter shows. Columns that are not named stay as they are, and all rows are
    /// looked at again.
    pub fn filter_columns(
        &mut self,
        range: &Option<String>,
        sheet: &Option<String>,
        columns: &[ColumnFilter],
    ) -> Result<String, String> {
        let (sheet, wanted) = match range {
            Some(range) => {
                let (sheet, area) = self.place(range, sheet)?;
                (sheet, Some(area))
            }
            None => (self.sheet(sheet)?, None),
        };
        let table = match wanted {
            Some(area) => self.tables_at(sheet, area)?.next(),
            None => None,
        };
        let old = self.xml(sheet)?.doc.root.child("autoFilter").cloned();
        let old_area = old.as_ref().and_then(|f| Area::parse(&f.attr("ref")?));
        let (place, area, data, filter) = match (table, wanted) {
            (Some(table), _) => {
                if table.header_rows == 0 {
                    return Err(format!(
                        "Table \"{}\" has no header row to filter by.",
                        table.name
                    ));
                }
                let data = Area {
                    bottom: table.area.bottom - table.totals_rows,
                    ..table.area
                };
                let root = &self.document(&table.part)?.root;
                let filter = root.child("autoFilter").cloned();
                let filter = filter.unwrap_or_else(|| element(root.prefix(), "autoFilter"));
                (Place::Table(table.part), data, data, filter)
            }
            (None, None) => {
                let filter = old
                    .zip(old_area)
                    .ok_or("The sheet has no filter. Give the \"range\".")?;
                (Place::Sheet, filter.1, filter.1, filter.0)
            }
            (None, Some(area)) if old_area == Some(area) => (
                Place::Sheet,
                area,
                area,
                old.unwrap_or_else(|| Element::new("autoFilter")),
            ),
            (None, Some(_)) => {
                if old_area.is_some() {
                    // Its rows would stay hidden, and a sheet has one filter only.
                    self.auto_filter(&None, &Some(self.sheet_name(sheet).to_owned()), true)?;
                }
                self.auto_filter(range, &Some(self.sheet_name(sheet).to_owned()), false)?;
                let filter = self.xml(sheet)?.doc.root.child("autoFilter").cloned();
                let filter = filter.ok_or("The filter could not be added.")?;
                let area = filter.attr("ref").and_then(|r| Area::parse(&r));
                let area = area.ok_or("The filter could not be added.")?;
                (Place::Sheet, area, area, filter)
            }
        };
        let filter = self.with_rules(filter.with("ref", area), area, columns)?;
        self.hide_filtered(sheet, data, &filter, None)?;
        match place {
            Place::Sheet => {
                let root = &mut self.xml_mut(sheet)?.doc.root;
                root.remove_all("autoFilter");
                root.insert_ordered(filter, ORDER);
                let target = format!("{}!{}", self.quoted_name(sheet), absolute(area));
                self.set_name("_xlnm._FilterDatabase", Some(sheet), Some(&target))?;
            }
            Place::Table(part) => self.set_table_filter(sheet, &part, filter)?,
        }
        Ok(format!("Filtered {}.", self.name_of(sheet, area)))
    }

    fn set_table_filter(
        &mut self,
        sheet: usize,
        part: &str,
        filter: Element,
    ) -> Result<(), String> {
        self.tables.remove(&sheet);
        self.shift_document(part, |root| {
            root.remove_all("autoFilter");
            root.insert_ordered(filter, super::tables::TABLE_ORDER);
        })
    }

    /// Gives a column of a table another rule, or none. The book has the values of the cells.
    pub fn filter_table_column(
        &mut self,
        book: &Workbook,
        sheet: usize,
        table: &Table,
        column: usize,
        rule: Option<Rule>,
    ) -> Result<(), String> {
        let area = Area {
            bottom: table.area.bottom - table.totals_rows,
            ..table.area
        };
        let root = &self.document(&table.part)?.root;
        let filter = root.child("autoFilter").cloned();
        let filter = filter.unwrap_or_else(|| element(root.prefix(), "autoFilter"));
        let filter = self.with_rule(filter.with("ref", area), column, rule, None);
        self.hide_filtered(sheet, area, &filter, Some(book))?;
        self.set_table_filter(sheet, &table.part, filter)
    }

    /// Puts rules into the filter element.
    fn with_rules(
        &mut self,
        mut filter: Element,
        area: Area,
        columns: &[ColumnFilter],
    ) -> Result<Element, String> {
        for column in columns {
            let col = column_index(&column.column)?;
            if !(area.left..=area.right).contains(&col) {
                return Err(format!(
                    "Column {} is outside of the filter {area}.",
                    col_name(col)
                ));
            }
            let id = (col - area.left) as usize;
            filter = self.with_rule(filter, id, column.rule()?, column.hide_button);
        }
        Ok(filter)
    }

    /// Puts the rule of one column into the filter element, or takes it out.
    fn with_rule(
        &mut self,
        mut filter: Element,
        id: usize,
        rule: Option<Rule>,
        hide_button: Option<bool>,
    ) -> Element {
        let date1904 = self.file.date1904();
        let prefix = filter.prefix().to_owned();
        let old = filter
            .all("filterColumn")
            .find(|e| e.index("colId") == Some(id));
        let hides_button = hide_button.unwrap_or_else(|| {
            old.is_some_and(|e| e.flag("hiddenButton", false) || !e.flag("showButton", true))
        });
        filter.retain_elements(|e| e.local() != "filterColumn" || e.index("colId") != Some(id));
        let rule = rule.and_then(|rule| rule.write(&prefix, self.styles(), date1904));
        if rule.is_none() && !hides_button {
            return filter;
        }
        let mut new = element(&prefix, "filterColumn").with("colId", id);
        if hides_button {
            new.set_attr("hiddenButton", "1");
        }
        new.children.extend(rule.map(Node::Element));
        // The columns are in order, before how the filter is sorted.
        let mut all: Vec<Element> = filter.all("filterColumn").cloned().collect();
        all.push(new);
        all.sort_by_key(|e| e.index("colId"));
        filter.remove_all("filterColumn");
        filter
            .children
            .splice(0..0, all.into_iter().map(Node::Element));
        filter
    }

    /// Shows the rows that fit all rules and hides the others. The book has the values, if they are
    /// known already.
    fn hide_filtered(
        &mut self,
        sheet: usize,
        area: Area,
        filter: &Element,
        book: Option<&Workbook>,
    ) -> Result<(), String> {
        let rules = read_columns(filter, self.styles());
        let Some(rows) = (area.top < area.bottom).then(|| area.top + 1..=area.bottom) else {
            return Ok(());
        };
        let mut hidden = HashSet::new();
        if !rules.is_empty() {
            let read;
            let book = match book {
                Some(book) => book,
                None => {
                    read = match self.current_values(sheet, area)? {
                        Some(book) => book,
                        None => self.file.read()?,
                    };
                    &read
                }
            };
            let cells = &book.sheets[sheet];
            for (column, rule) in rules {
                let col = area.left + column;
                let own = cells
                    .rows
                    .range(rows.clone())
                    .filter_map(|(_, r)| r.cell(col));
                let test = rule.test(book, own);
                let fits = |row: &u32| test.accepts(book, cells.cell(*row, col));
                hidden.extend(rows.clone().filter(|row| !fits(row)));
            }
        }
        for row in rows {
            let is_hidden = self
                .xml(sheet)?
                .row_element(row)
                .is_some_and(|e| e.flag("hidden", false));
            match (is_hidden, hidden.contains(&row)) {
                (false, true) => {
                    self.xml_mut(sheet)?
                        .row_mut(row)
                        .element
                        .set_attr("hidden", "1");
                }
                (true, false) => self
                    .xml_mut(sheet)?
                    .row_mut(row)
                    .element
                    .remove_attr("hidden"),
                _ => {}
            }
        }
        // Totals leave out the rows a filter hides.
        self.touch(sheet, area);
        Ok(())
    }
}
