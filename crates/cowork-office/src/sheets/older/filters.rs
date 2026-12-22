//! Filters, sorting, and tables, in the form that every new workbook has them.

use super::looks::Change;
use super::looks::Looks;
use crate::sheets::model::Area;
use crate::sheets::sheet_xml::text_element;
use crate::sheets::xml::Element;

const MAIN: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";

pub enum Filter {
    /// Only these values.
    Values {
        blanks: bool,
        texts: Vec<String>,
        /// Year, month, day, hour, minute, and second, with how many of them count.
        dates: Vec<([u16; 6], usize)>,
    },
    /// One or two comparisons, by the number of their operator.
    Tests {
        joins: bool,
        tests: Vec<(u8, String)>,
    },
    Top {
        is_top: bool,
        is_percent: bool,
        count: u16,
    },
    /// Values that depend on the day or on the other values.
    Changing(u32),
    Look {
        change: Box<Change>,
        is_fill: bool,
    },
    /// A look that the styles have already.
    Known {
        change: u32,
        is_fill: bool,
    },
    Icon {
        set: u32,
        icon: Option<u32>,
    },
}

pub struct FilterColumn {
    pub index: u32,
    pub hides_button: bool,
    pub filter: Option<Filter>,
}

fn changing_name(kind: u32) -> Option<String> {
    const NAMES: [&str; 18] = [
        "aboveAverage",
        "belowAverage",
        "tomorrow",
        "today",
        "yesterday",
        "nextWeek",
        "thisWeek",
        "lastWeek",
        "nextMonth",
        "thisMonth",
        "lastMonth",
        "nextQuarter",
        "thisQuarter",
        "lastQuarter",
        "nextYear",
        "thisYear",
        "lastYear",
        "yearToDate",
    ];
    Some(match kind {
        1 | 2 => NAMES[kind as usize - 1].to_owned(),
        8..=0x17 => NAMES[kind as usize - 6].to_owned(),
        0x18..=0x1B => format!("Q{}", kind - 0x17),
        0x1C..=0x27 => format!("M{}", kind - 0x1B),
        _ => return None,
    })
}

/// The sets of icons by the number that .xlsb files have for them.
pub const ICON_SETS: [&str; 20] = [
    "3Arrows",
    "3ArrowsGray",
    "3Flags",
    "3TrafficLights1",
    "3TrafficLights2",
    "3Signs",
    "3Symbols",
    "3Symbols2",
    "4Arrows",
    "4ArrowsGray",
    "4RedToBlack",
    "4Rating",
    "4TrafficLights",
    "5Arrows",
    "5ArrowsGray",
    "5Rating",
    "5Quarters",
    "3Stars",
    "3Triangles",
    "5Boxes",
];

/// The usual icons with as many parts, in place of ones that Excel 2007 does not have.
pub fn spare_icons(parts: usize) -> u32 {
    match parts {
        5 => 16,
        4 => 12,
        _ => 3,
    }
}

impl FilterColumn {
    pub fn element(self, looks: &mut Looks) -> Option<Element> {
        let mut e = Element::new("filterColumn").with("colId", self.index);
        if self.hides_button {
            e.set_attr("hiddenButton", "1");
        }
        let filter = self.filter.and_then(|f| f.element(looks));
        if filter.is_none() && !self.hides_button {
            return None;
        }
        if let Some(filter) = filter {
            e.push(filter);
        }
        Some(e)
    }
}

impl Filter {
    fn element(self, looks: &mut Looks) -> Option<Element> {
        const OPERATORS: [&str; 6] = [
            "lessThan",
            "equal",
            "lessThanOrEqual",
            "greaterThan",
            "notEqual",
            "greaterThanOrEqual",
        ];
        const GROUPS: [&str; 6] = ["year", "month", "day", "hour", "minute", "second"];
        Some(match self {
            Self::Values {
                blanks,
                texts,
                dates,
            } => {
                let mut e = Element::new("filters");
                if blanks {
                    e.set_attr("blank", "1");
                }
                for text in texts {
                    e.push(Element::new("filter").with("val", text));
                }
                for (parts, count) in dates {
                    let count = count.clamp(1, 6);
                    let mut item = Element::new("dateGroupItem");
                    for (name, value) in GROUPS.into_iter().zip(parts).take(count) {
                        item.set_attr(name, &value.to_string());
                    }
                    item.set_attr("dateTimeGrouping", GROUPS[count - 1]);
                    e.push(item);
                }
                e
            }
            Self::Tests { joins, tests } => {
                let mut e = Element::new("customFilters");
                if joins {
                    e.set_attr("and", "1");
                }
                for (operator, value) in tests.into_iter().take(2) {
                    let mut test = Element::new("customFilter");
                    let name = OPERATORS.get(usize::from(operator).checked_sub(1)?)?;
                    if *name != "equal" {
                        test.set_attr("operator", name);
                    }
                    e.push(test.with("val", value));
                }
                if e.children.is_empty() {
                    return None;
                }
                e
            }
            Self::Top {
                is_top,
                is_percent,
                count,
            } => {
                let mut e = Element::new("top10");
                if !is_top {
                    e.set_attr("top", "0");
                }
                if is_percent {
                    e.set_attr("percent", "1");
                }
                e.with("val", count)
            }
            Self::Changing(kind) => {
                Element::new("dynamicFilter").with("type", changing_name(kind)?)
            }
            Self::Look { change, is_fill } => {
                let change = looks.add_change(*change)? as u32;
                return Self::Known { change, is_fill }.element(looks);
            }
            Self::Known { change, is_fill } => {
                let mut e = Element::new("colorFilter").with("dxfId", change);
                if !is_fill {
                    e.set_attr("cellColor", "0");
                }
                e
            }
            Self::Icon { set, icon } => {
                let set = ICON_SETS.get(set as usize)?;
                let mut e = Element::new("iconFilter").with("iconSet", set);
                if let Some(icon) = icon {
                    e.set_attr("iconId", &icon.to_string());
                }
                e
            }
        })
    }
}

/// What cells are sorted by, when it is not their value.
#[derive(Debug, Clone, Copy)]
pub enum SortLook {
    Fill(u32),
    Font(u32),
    Icon { set: u32, icon: Option<u32> },
}

pub struct SortKey {
    pub area: Area,
    pub is_descending: bool,
    /// The texts whose order counts, instead of the alphabet.
    pub list: Option<String>,
    pub look: Option<SortLook>,
}

/// How rows or columns were sorted last.
#[derive(Default)]
pub struct Sorting {
    pub area: Option<Area>,
    pub by_column: bool,
    pub minds_case: bool,
    pub keys: Vec<SortKey>,
}

impl Sorting {
    pub fn element(&self) -> Option<Element> {
        let area = self.area.filter(|_| !self.keys.is_empty())?;
        let mut e = Element::new("sortState");
        if self.by_column {
            e.set_attr("columnSort", "1");
        }
        if self.minds_case {
            e.set_attr("caseSensitive", "1");
        }
        e.set_attr("ref", &area.to_string());
        for key in self.keys.iter().take(64) {
            let mut condition = Element::new("sortCondition");
            if key.is_descending {
                condition.set_attr("descending", "1");
            }
            match key.look {
                Some(SortLook::Fill(change)) => {
                    condition.set_attr("sortBy", "cellColor");
                    condition.set_attr("dxfId", &change.to_string());
                }
                Some(SortLook::Font(change)) => {
                    condition.set_attr("sortBy", "fontColor");
                    condition.set_attr("dxfId", &change.to_string());
                }
                Some(SortLook::Icon { set, icon }) => {
                    condition.set_attr("sortBy", "icon");
                    if let Some(set) = ICON_SETS.get(set as usize) {
                        condition.set_attr("iconSet", set);
                    }
                    if let Some(icon) = icon {
                        condition.set_attr("iconId", &icon.to_string());
                    }
                }
                None => {}
            }
            condition.set_attr("ref", &key.area.to_string());
            if let Some(list) = &key.list {
                condition.set_attr("customList", list);
            }
            e.push(condition);
        }
        Some(e)
    }
}

pub fn auto_filter(
    area: Area,
    columns: Vec<FilterColumn>,
    sorting: Option<Element>,
    looks: &mut Looks,
) -> Element {
    let mut e = Element::new("autoFilter").with("ref", area);
    let mut columns = columns;
    columns.sort_by_key(|c| c.index);
    columns.dedup_by_key(|c| c.index);
    for column in columns {
        if let Some(column) = column.element(looks) {
            e.push(column);
        }
    }
    if let Some(sorting) = sorting {
        e.push(sorting);
    }
    e
}

#[derive(Default)]
pub struct Column {
    pub name: String,
    /// What the row of totals shows, by its number.
    pub total: u32,
    pub total_text: Option<String>,
    pub total_formula: Option<String>,
    pub formula: Option<String>,
    /// Changes to the look of its parts, by the attribute that names each.
    pub looks: Vec<(&'static str, u32)>,
}

pub struct Table {
    pub name: String,
    pub comment: Option<String>,
    pub area: Area,
    pub has_header: bool,
    pub has_totals: bool,
    pub columns: Vec<Column>,
    pub filter: Option<Element>,
    pub sorting: Option<Element>,
    pub style: Option<String>,
    /// First column, last column, bands of rows, and bands of columns.
    pub parts: [bool; 4],
    /// Changes to the look of its parts, by the attribute that names each.
    pub looks: Vec<(&'static str, u32)>,
}

impl Table {
    /// Whether the columns fit the cells, which Excel insists on.
    pub fn is_whole(&self) -> bool {
        let mut names: Vec<String> = self.columns.iter().map(|c| c.name.to_lowercase()).collect();
        names.sort();
        let count = names.len();
        names.dedup();
        let rows = u32::from(self.has_header) + u32::from(self.has_totals) + 1;
        names.len() == count
            && count == self.area.cols() as usize
            && self.area.rows() >= rows
            && !names.iter().any(String::is_empty)
    }

    /// The part for a table with this number and a name that no other has.
    pub fn element(&self, id: usize, name: &str) -> Element {
        const TOTALS: [&str; 10] = [
            "none",
            "average",
            "count",
            "countNums",
            "max",
            "min",
            "sum",
            "stdDev",
            "var",
            "custom",
        ];
        let mut e = Element::new("table")
            .with("xmlns", MAIN)
            .with("id", id)
            .with("name", name)
            .with("displayName", name);
        if let Some(comment) = &self.comment {
            e.set_attr("comment", comment);
        }
        e.set_attr("ref", &self.area.to_string());
        if !self.has_header {
            e.set_attr("headerRowCount", "0");
        }
        if self.has_totals {
            e.set_attr("totalsRowCount", "1");
        } else {
            e.set_attr("totalsRowShown", "0");
        }
        for (name, change) in &self.looks {
            e.set_attr(name, &change.to_string());
        }
        for part in [&self.filter, &self.sorting].into_iter().flatten() {
            e.push(part.clone());
        }
        let mut columns = Element::new("tableColumns").with("count", self.columns.len());
        for (i, column) in self.columns.iter().enumerate() {
            let mut item = Element::new("tableColumn").with("id", i + 1);
            let name = crate::sheets::sheet_xml::escape_text(&column.name);
            item.set_attr("name", &name.replace('\n', "_x000a_"));
            for (name, change) in &column.looks {
                item.set_attr(name, &change.to_string());
            }
            if self.has_totals {
                if let Some(total) = TOTALS.get(column.total as usize).filter(|t| **t != "none") {
                    item.set_attr("totalsRowFunction", total);
                } else if let Some(text) = &column.total_text {
                    item.set_attr("totalsRowLabel", text);
                }
            }
            for (name, formula) in [
                ("calculatedColumnFormula", &column.formula),
                ("totalsRowFormula", &column.total_formula),
            ] {
                if let Some(formula) = formula {
                    item.push(text_element(name.into(), formula));
                }
            }
            columns.push(item);
        }
        e.push(columns);
        let mut style = Element::new("tableStyleInfo");
        if let Some(name) = &self.style {
            style.set_attr("name", name);
        }
        for (name, is_on) in [
            "showFirstColumn",
            "showLastColumn",
            "showRowStripes",
            "showColumnStripes",
        ]
        .into_iter()
        .zip(self.parts)
        {
            style.set_attr(name, if is_on { "1" } else { "0" });
        }
        e.push(style);
        e
    }
}
