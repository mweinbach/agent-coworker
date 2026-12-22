//! Conditional formats and data validation, which .xls and .xlsb files number in the same way.

use super::filters::ICON_SETS;
use super::looks::Color;
use crate::sheets::model::Area;
use crate::sheets::xml::Element;

/// The namespace of what Excel 2010 added.
pub const NEWER: &str = "http://schemas.microsoft.com/office/spreadsheetml/2009/9/main";

/// Ranges as one attribute has them.
pub fn area_list(areas: &[Area]) -> String {
    let names: Vec<String> = areas.iter().map(ToString::to_string).collect();
    names.join(" ")
}

/// The cell that formulas for these ranges count from.
pub fn first_cell(areas: &[Area]) -> (u32, u32) {
    let all = areas.iter().copied().reduce(Area::union);
    all.map_or((0, 0), |a| (a.top, a.left))
}

/// A value that a rule compares cells with, such as the lowest one of the range.
#[derive(Clone)]
pub struct Mark {
    pub kind: u32,
    pub number: f64,
    pub formula: Option<String>,
    pub includes_equal: bool,
}

impl Mark {
    pub fn kind_name(kind: u32) -> &'static str {
        match kind {
            2 => "min",
            3 => "max",
            4 => "percent",
            5 => "percentile",
            7 => "formula",
            _ => "num",
        }
    }

    fn element(&self) -> Element {
        let mut e = Element::new("cfvo").with("type", Self::kind_name(self.kind));
        match &self.formula {
            Some(formula) => e.set_attr("val", formula),
            None if matches!(self.kind, 2 | 3) => {}
            None => e.set_attr("val", &crate::sheets::edit::format_number(self.number)),
        }
        if !self.includes_equal {
            e.set_attr("gte", "0");
        }
        e
    }
}

pub fn color_scale(marks: &[Mark], colors: &[Color]) -> Element {
    let mut e = Element::new("colorScale");
    marks.iter().for_each(|m| e.push(m.element()));
    colors.iter().for_each(|c| e.push(c.element("color")));
    e
}

pub fn data_bar(marks: &[Mark; 2], color: Color, lengths: (u8, u8), shows_value: bool) -> Element {
    let mut e = Element::new("dataBar");
    if lengths != (10, 90) {
        e.set_attr("minLength", &lengths.0.min(100).to_string());
        e.set_attr("maxLength", &lengths.1.min(100).to_string());
    }
    if !shows_value {
        e.set_attr("showValue", "0");
    }
    marks.iter().for_each(|m| e.push(m.element()));
    e.push(color.element("color"));
    e
}

pub fn icon_set(set: u32, marks: &[Mark], shows_value: bool, is_reversed: bool) -> Option<Element> {
    let mut e = Element::new("iconSet").with("iconSet", ICON_SETS.get(set as usize)?);
    if !shows_value {
        e.set_attr("showValue", "0");
    }
    if is_reversed {
        e.set_attr("reverse", "1");
    }
    marks.iter().for_each(|m| e.push(m.element()));
    Some(e)
}

#[derive(Default)]
pub struct Rule {
    /// What it checks, which decides the rest.
    pub template: u32,
    pub operator: u32,
    pub priority: i32,
    pub stops: bool,
    /// How many items, how many standard deviations, or which kind of text rule.
    pub parameter: u32,
    pub is_top: bool,
    pub is_percent: bool,
    pub formulas: Vec<String>,
    /// The text that cells are searched for, when the file has it apart from the formula.
    pub text: Option<String>,
    /// The number of the look that cells get.
    pub change: Option<usize>,
    /// Colors, bars, or icons.
    pub visual: Option<Element>,
    /// The identifier of more about the rule that only newer versions know.
    pub id: Option<String>,
}

impl Rule {
    pub fn element(&self) -> Element {
        const TIMES: [&str; 10] = [
            "today",
            "tomorrow",
            "yesterday",
            "last7Days",
            "lastMonth",
            "nextMonth",
            "thisWeek",
            "nextWeek",
            "lastWeek",
            "thisMonth",
        ];
        const TEXTS: [(&str, &str); 4] = [
            ("containsText", "containsText"),
            ("notContainsText", "notContains"),
            ("beginsWith", "beginsWith"),
            ("endsWith", "endsWith"),
        ];
        let mut e = Element::new("cfRule");
        let mut kind = "expression";
        let mut more: Vec<(&str, String)> = Vec::new();
        match self.template {
            0 => {
                if let Some(operator) = comparison(self.operator) {
                    kind = "cellIs";
                    more.push(("operator", operator.into()));
                }
            }
            2 => kind = "colorScale",
            3 => kind = "dataBar",
            4 => kind = "iconSet",
            5 => {
                kind = "top10";
                more.push(("rank", self.parameter.clamp(1, 1_000).to_string()));
                if !self.is_top {
                    more.push(("bottom", "1".into()));
                }
                if self.is_percent {
                    more.push(("percent", "1".into()));
                }
            }
            7 => kind = "uniqueValues",
            8 => {
                let formula = self.formulas.first();
                let text = self
                    .text
                    .clone()
                    .or_else(|| formula.and_then(|f| quoted_text(f)));
                if let Some((text, (name, operator))) =
                    text.zip(TEXTS.get(self.parameter as usize).copied())
                {
                    kind = name;
                    more.push(("operator", operator.into()));
                    more.push(("text", text));
                }
            }
            9 => kind = "containsBlanks",
            10 => kind = "notContainsBlanks",
            11 => kind = "containsErrors",
            12 => kind = "notContainsErrors",
            15..=24 => {
                kind = "timePeriod";
                let time = TIMES[self.template as usize - 15];
                more.push(("timePeriod", time.into()));
            }
            25 | 26 | 29 | 30 => {
                kind = "aboveAverage";
                if matches!(self.template, 26 | 30) {
                    more.push(("aboveAverage", "0".into()));
                }
                if self.template >= 29 {
                    more.push(("equalAverage", "1".into()));
                }
                if self.parameter > 0 {
                    more.push(("stdDev", self.parameter.min(3).to_string()));
                }
            }
            27 => kind = "duplicateValues",
            _ => {}
        }
        e.set_attr("type", kind);
        if let Some(change) = self.change {
            e.set_attr("dxfId", &change.to_string());
        }
        e.set_attr("priority", &self.priority.max(1).to_string());
        if self.stops {
            e.set_attr("stopIfTrue", "1");
        }
        for (name, value) in more {
            e.set_attr(name, &value);
        }
        for formula in self.formulas.iter().take(3) {
            e.push(Element::new("formula").with_text(formula));
        }
        if let Some(visual) = &self.visual {
            e.push(visual.clone());
        }
        if let Some(id) = &self.id {
            let id = Element::new("x14:id").with_text(id);
            let more = Element::new("ext")
                .with("uri", "{B025F937-C7B1-47D3-B67F-A62EFF666E3E}")
                .with("xmlns:x14", NEWER)
                .with_child(id);
            e.push(Element::new("extLst").with_child(more));
        }
        e
    }

    /// Whether the rule has everything that its kind needs.
    pub fn is_whole(&self) -> bool {
        match self.template {
            2..=4 => self.visual.is_some(),
            0 if matches!(self.operator, 1 | 2) => self.formulas.len() >= 2,
            0 | 1 => !self.formulas.is_empty(),
            _ => true,
        }
    }
}

/// The first text in a formula that a rule about text has.
fn quoted_text(formula: &str) -> Option<String> {
    let (_, rest) = formula.split_once('"')?;
    let mut out = String::new();
    let mut chars = rest.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '"' && chars.next_if_eq(&'"').is_none() {
            return Some(out);
        }
        out.push(c);
    }
    None
}

pub fn comparison(code: u32) -> Option<&'static str> {
    const NAMES: [&str; 8] = [
        "between",
        "notBetween",
        "equal",
        "notEqual",
        "greaterThan",
        "lessThan",
        "greaterThanOrEqual",
        "lessThanOrEqual",
    ];
    NAMES.get(code.checked_sub(1)? as usize).copied()
}

/// What people may enter in some cells.
#[derive(Default)]
pub struct Validation {
    pub flags: u32,
    pub prompt_title: String,
    pub prompt: String,
    pub error_title: String,
    pub error: String,
    pub formulas: Vec<String>,
    pub areas: Vec<Area>,
}

impl Validation {
    pub fn element(&self) -> Element {
        const KINDS: [&str; 8] = [
            "none",
            "whole",
            "decimal",
            "list",
            "date",
            "time",
            "textLength",
            "custom",
        ];
        let on = |bit: u32| self.flags >> bit & 1 != 0;
        let mut e = Element::new("dataValidation");
        let kind = (self.flags & 15) as usize;
        if let Some(name) = KINDS.get(kind).filter(|_| kind > 0) {
            e.set_attr("type", name);
        }
        match self.flags >> 4 & 7 {
            1 => e.set_attr("errorStyle", "warning"),
            2 => e.set_attr("errorStyle", "information"),
            _ => {}
        }
        let operator = comparison((self.flags >> 20 & 15) + 1);
        if let Some(operator) = operator.filter(|o| *o != "between") {
            e.set_attr("operator", operator);
        }
        for (bit, name) in [
            (8, "allowBlank"),
            (9, "showDropDown"),
            (18, "showInputMessage"),
            (19, "showErrorMessage"),
        ] {
            if on(bit) {
                e.set_attr(name, "1");
            }
        }
        for (name, text) in [
            ("errorTitle", &self.error_title),
            ("error", &self.error),
            ("promptTitle", &self.prompt_title),
            ("prompt", &self.prompt),
        ] {
            if !text.is_empty() {
                let text = crate::sheets::sheet_xml::escape_text(text);
                e.set_attr(name, &text);
            }
        }
        e.set_attr("sqref", &area_list(&self.areas));
        for (i, formula) in self.formulas.iter().take(2).enumerate() {
            e.push(Element::new(format!("formula{}", i + 1)).with_text(formula));
        }
        e
    }
}

/// The formats for some ranges, as the sheet has them.
pub fn conditional_formats(areas: &[Area], rules: &[Rule]) -> Option<Element> {
    if areas.is_empty() || rules.is_empty() {
        return None;
    }
    let mut e = Element::new("conditionalFormatting").with("sqref", area_list(areas));
    rules.iter().for_each(|r| e.push(r.element()));
    Some(e)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_about_text_find_it_in_their_formula() {
        let rule = Rule {
            template: 8,
            parameter: 0,
            priority: 2,
            formulas: vec!["NOT(ISERROR(SEARCH(\"a\"\"b\",A1)))".into()],
            ..Rule::default()
        };
        let e = rule.element();
        assert_eq!(e.attr("type").as_deref(), Some("containsText"));
        assert_eq!(e.attr("text").as_deref(), Some("a\"b"));
        // Without a text it is an ordinary formula.
        let rule = Rule {
            formulas: vec!["LEFT(A1,3)=B1".into()],
            ..rule
        };
        assert_eq!(rule.element().attr("type").as_deref(), Some("expression"));
    }
}
