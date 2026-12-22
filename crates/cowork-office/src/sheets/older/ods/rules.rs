//! Rules for cells: how they look for some values, and what people may enter.

use super::Reader;
use super::sheet::{Spread, Table};
use super::values::points;
use crate::sheets::model::{Area, cell_name};
use crate::sheets::older::extras::{BarLook, bar_extension, chart_extension};
use crate::sheets::older::filters::{ICON_SETS, spare_icons};
use crate::sheets::older::looks::Color;
use crate::sheets::older::rules::{
    Mark, Rule, Validation, color_scale, conditional_formats, first_cell, icon_set,
};
use crate::sheets::styles::hex;
use crate::sheets::xml::Element;

const MAX_RULES: usize = 20_000;
/// Icons from here on are not in an ordinary workbook.
const NEWER_ICONS: usize = 17;
/// The longest list that a rule can have in itself.
const MAX_LIST: usize = 255;

/// Splits the arguments of a function where nothing is around the mark.
fn arguments<'t>(text: &'t str, marks: &[char]) -> Vec<&'t str> {
    let mut out = Vec::new();
    let (mut depth, mut start) = (0u32, 0);
    let mut quote = None;
    for (i, c) in text.char_indices() {
        match (quote, c) {
            (Some(open), _) => {
                if c == open {
                    quote = None;
                }
            }
            (None, '"' | '\'') => quote = Some(c),
            (None, '(' | '[' | '{') => depth += 1,
            (None, ')' | ']' | '}') => depth = depth.saturating_sub(1),
            (None, _) if depth == 0 && marks.contains(&c) => {
                out.push(text[start..i].trim());
                start = i + c.len_utf8();
            }
            _ => {}
        }
    }
    out.push(text[start..].trim());
    out
}

/// The name of a function and what is in its parentheses.
fn call(text: &str) -> Option<(&str, &str)> {
    let (name, rest) = text.trim().split_once('(')?;
    Some((name.trim(), rest.trim_end().strip_suffix(')')?))
}

/// Takes the name of the notation away, such as `of:`.
fn without_notation(text: &str) -> &str {
    let text = text.trim();
    ["of:", "oooc:"]
        .iter()
        .find_map(|n| text.strip_prefix(n))
        .unwrap_or(text)
}

/// The number of a comparison and what comes after it.
fn comparison(text: &str) -> Option<(u32, &str)> {
    const SIGNS: [(&str, u32); 7] = [
        ("<=", 8),
        (">=", 7),
        ("!=", 4),
        ("<>", 4),
        ("<", 6),
        (">", 5),
        ("=", 3),
    ];
    let text = text.trim();
    let (sign, number) = SIGNS.iter().find(|(sign, _)| text.starts_with(sign))?;
    Some((*number, text[sign.len()..].trim()))
}

/// A text in quotes, without them.
fn literal(text: &str) -> Option<String> {
    let inner = text.trim().strip_prefix('"')?.strip_suffix('"')?;
    Some(inner.replace("\"\"", "\""))
}

/// The day that a rule is about, with the formula that says so in Excel.
fn day_rule(name: &str, cell: &str) -> Option<(u32, String)> {
    let month = |step: &str| {
        let then = format!("EDATE(TODAY(),{step})");
        format!("AND(MONTH({cell})=MONTH({then}),YEAR({cell})=YEAR({then}))")
    };
    let year = |step: &str| (1, format!("YEAR({cell})=YEAR(TODAY()){step}"));
    Some(match name {
        "today" => (15, format!("FLOOR({cell},1)=TODAY()")),
        "tomorrow" => (16, format!("FLOOR({cell},1)=TODAY()+1")),
        "yesterday" => (17, format!("FLOOR({cell},1)=TODAY()-1")),
        "last-7-days" => (
            18,
            format!("AND(TODAY()-FLOOR({cell},1)<=6,FLOOR({cell},1)<=TODAY())"),
        ),
        "last-month" => (19, month("0-1")),
        "next-month" => (20, month("0+1")),
        "this-week" => (
            21,
            format!(
                "AND(TODAY()-ROUNDDOWN({cell},0)<=WEEKDAY(TODAY())-1,ROUNDDOWN({cell},0)-TODAY()<=7-WEEKDAY(TODAY()))"
            ),
        ),
        "next-week" => (
            22,
            format!(
                "AND(ROUNDDOWN({cell},0)-TODAY()>(7-WEEKDAY(TODAY())),ROUNDDOWN({cell},0)-TODAY()<(15-WEEKDAY(TODAY())))"
            ),
        ),
        "last-week" => (
            23,
            format!(
                "AND(TODAY()-ROUNDDOWN({cell},0)>=(WEEKDAY(TODAY())),TODAY()-ROUNDDOWN({cell},0)<(WEEKDAY(TODAY())+7))"
            ),
        ),
        "this-month" => (24, month("0")),
        "this-year" => year(""),
        "last-year" => year("-1"),
        "next-year" => year("+1"),
        _ => return None,
    })
}

/// Where the formulas of a rule count from, and where its cells start.
#[derive(Clone, Copy)]
struct Base {
    from: (u32, u32),
    to: (u32, u32),
}

impl Reader<'_, '_> {
    pub fn has_rules(&self, style: &str) -> bool {
        self.styles.ruled.contains(style)
    }

    fn rule_formula(&mut self, text: &str, base: Base) -> Option<String> {
        let formula = self.formulas.expression(text)?;
        Some(self.formulas.moved(&formula, base.from, base.to))
    }

    /// Reads when a style applies, in the words of the format or of LibreOffice.
    fn read_test(&mut self, text: &str, base: Base) -> Option<Rule> {
        let text = without_notation(text);
        let text = text.strip_prefix("cell-content()").unwrap_or(text).trim();
        let text = text.strip_prefix("cell-content-is-").unwrap_or(text);
        let mut rule = Rule::default();
        if let Some((operator, value)) = comparison(text) {
            rule.operator = operator;
            rule.formulas.push(self.rule_formula(value, base)?);
            return Some(rule);
        }
        let (name, inside) = call(text).unwrap_or((text, ""));
        let cell = cell_name(base.to.0, base.to.1);
        match name {
            "between" | "not-between" => {
                rule.operator = if name == "between" { 1 } else { 2 };
                let ends = arguments(inside, &[',']);
                let ends = if ends.len() == 2 {
                    ends
                } else {
                    arguments(inside, &[';'])
                };
                for end in ends.into_iter().take(2) {
                    rule.formulas.push(self.rule_formula(end, base)?);
                }
            }
            "formula-is" | "is-true-formula" => {
                rule.template = 1;
                rule.formulas.push(self.rule_formula(inside, base)?);
            }
            "duplicate" => rule.template = 27,
            "unique" => rule.template = 7,
            "top-elements" | "bottom-elements" | "top-percent" | "bottom-percent" => {
                rule.template = 5;
                rule.parameter = inside.trim().parse::<f64>().ok()?.clamp(1.0, 1_000.0) as u32;
                rule.is_top = name.starts_with("top");
                rule.is_percent = name.ends_with("percent");
            }
            "above-average" => rule.template = 25,
            "below-average" => rule.template = 26,
            "above-equal-average" => rule.template = 29,
            "below-equal-average" => rule.template = 30,
            "error" | "is-error" => {
                rule.template = 11;
                rule.formulas.push(format!("ISERROR({cell})"));
            }
            "no-error" | "is-no-error" => {
                rule.template = 12;
                rule.formulas.push(format!("NOT(ISERROR({cell}))"));
            }
            "contains-text" | "not-contains-text" | "begins-with" | "ends-with" => {
                let wanted = self.rule_formula(inside, base)?;
                let (kind, formula) = match name {
                    "contains-text" => (0, format!("NOT(ISERROR(SEARCH({wanted},{cell})))")),
                    "not-contains-text" => (1, format!("ISERROR(SEARCH({wanted},{cell}))")),
                    "begins-with" => (2, format!("LEFT({cell},LEN({wanted}))={wanted}")),
                    _ => (3, format!("RIGHT({cell},LEN({wanted}))={wanted}")),
                };
                rule.text = literal(inside);
                // A text that is in another cell takes an ordinary formula.
                rule.template = if rule.text.is_some() { 8 } else { 1 };
                rule.parameter = kind;
                rule.formulas.push(formula);
            }
            _ => return None,
        }
        Some(rule)
    }

    fn read_marks(&mut self, e: &Element, base: Base) -> Option<Vec<(Mark, Option<Color>)>> {
        let mut marks = Vec::new();
        for entry in e.elements().take(10) {
            let value = entry.attr("calcext:value").unwrap_or_default();
            let kind = match entry.attr("calcext:type").as_deref() {
                Some("minimum") => 2,
                Some("maximum") => 3,
                Some("percent") => 4,
                Some("percentile") => 5,
                Some("formula") => 7,
                Some("auto-minimum") => 8,
                Some("auto-maximum") => 9,
                _ => 0,
            };
            let formula = match kind {
                7 => {
                    let text = without_notation(&value);
                    Some(self.rule_formula(text.strip_prefix('=').unwrap_or(text), base)?)
                }
                _ => None,
            };
            let mark = Mark {
                kind,
                number: value.trim().parse().unwrap_or(0.0),
                formula,
                includes_equal: true,
            };
            let color = entry.attr("calcext:color").and_then(|c| hex(&c));
            marks.push((mark, color.map(super::looks::rgb)));
        }
        Some(marks)
    }

    fn read_rule(&mut self, e: &Element, base: Base, bars: &mut Vec<BarLook>) -> Option<Rule> {
        let is_shown = e.flag("calcext:show-value", true);
        match e.local() {
            "condition" => {
                let own = e
                    .attr("calcext:base-cell-address")
                    .and_then(|a| self.formulas.cell(&a));
                let base = Base {
                    from: own.unwrap_or(base.to),
                    ..base
                };
                let mut rule = self.read_test(&e.attr("calcext:value")?, base)?;
                let style = e.attr("calcext:apply-style-name")?;
                rule.change = self.looks.change(&style, &self.styles, self.book);
                // The first condition that is true is the only one.
                rule.stops = true;
                Some(rule)
            }
            "date-is" => {
                let day = e.attr("calcext:date")?;
                let (template, formula) = day_rule(&day, &cell_name(base.to.0, base.to.1))?;
                let style = e.attr("calcext:style")?;
                Some(Rule {
                    template,
                    formulas: vec![formula],
                    change: self.looks.change(&style, &self.styles, self.book),
                    ..Rule::default()
                })
            }
            "color-scale" => {
                let marks = self.read_marks(e, base)?;
                let (marks, colors): (Vec<Mark>, Vec<Option<Color>>) = marks.into_iter().unzip();
                let colors: Vec<Color> = colors.into_iter().flatten().collect();
                (matches!(marks.len(), 2 | 3) && marks.len() == colors.len()).then(|| Rule {
                    template: 2,
                    visual: Some(color_scale(&marks, &colors)),
                    ..Rule::default()
                })
            }
            "data-bar" => {
                let marks = self.read_marks(e, base)?.into_iter().map(|m| m.0);
                let marks: [Mark; 2] = marks.collect::<Vec<_>>().try_into().ok()?;
                let color = |name: &str| e.attr(name).and_then(|c| hex(&c)).map(super::looks::rgb);
                let axis = match e.attr("calcext:axis-position").as_deref() {
                    Some("middle") => 1,
                    Some("none") => 2,
                    _ => 0,
                };
                let negative = color("calcext:negative-color");
                let flags = u8::from(e.flag("calcext:gradient", true)) << 1
                    | u8::from(negative.is_some()) << 2;
                let black = || super::looks::rgb([0; 3]);
                let mut colors = vec![color("calcext:positive-color")?];
                colors.extend(negative);
                colors.push(color("calcext:axis-color").unwrap_or_else(black));
                let length = |name: &str, usual: f64| {
                    e.number(name).unwrap_or(usual).clamp(0.0, 100.0) as u8
                };
                let lengths = (
                    length("calcext:min-length", 0.0),
                    length("calcext:max-length", 100.0),
                );
                let mut look = BarLook::new(0, axis, flags);
                look.finish(marks, lengths, is_shown, &colors, true);
                self.bars += 1;
                look.id = format!("{{00000000-0000-4000-8000-{:012X}}}", self.bars);
                let rule = Rule {
                    template: 3,
                    visual: look.usual(),
                    id: Some(look.id.clone()),
                    ..Rule::default()
                };
                bars.push(look);
                Some(rule)
            }
            "icon-set" => {
                let name = e.attr("calcext:icon-set-type")?;
                let marks = self.read_marks(e, base)?;
                let marks: Vec<Mark> = marks.into_iter().map(|m| m.0).collect();
                let count = name.chars().next()?.to_digit(10)? as usize;
                if marks.len() != count {
                    return None;
                }
                let known = ICON_SETS.iter().position(|s| *s == name);
                let set = known.filter(|s| *s < NEWER_ICONS).map_or_else(|| {
                    self.book.note("Some icons in cells are now other ones, because an ordinary workbook of this kind does not have them.");
                    spare_icons(count)
                }, |s| s as u32);
                let is_reversed = e.flag("calcext:reverse", false);
                Some(Rule {
                    template: 4,
                    visual: icon_set(set, &marks, is_shown, is_reversed),
                    ..Rule::default()
                })
            }
            _ => None,
        }
    }

    /// Adds the rules, the small charts in cells, and what people may enter.
    pub fn write_rules(&mut self, table: &mut Table) {
        let mut groups: Vec<(Vec<Area>, Vec<Rule>)> = Vec::new();
        let mut bars = Vec::new();
        let mut unread = 0;
        for format in std::mem::take(&mut table.rules) {
            let areas = format
                .attr("calcext:target-range-address")
                .unwrap_or_default();
            let areas = self.formulas.areas(&areas);
            let to = first_cell(&areas);
            let mut rules = Vec::new();
            for e in format.elements().take(MAX_RULES) {
                let mut own = Vec::new();
                match self.read_rule(e, Base { from: to, to }, &mut own) {
                    Some(rule) => rules.push(rule),
                    None => unread += 1,
                }
                bars.extend(own.into_iter().map(|bar| (areas.clone(), bar)));
            }
            groups.push((areas, rules));
        }
        // LibreOffice writes rules twice, for programs that only know the older way.
        let ruled = std::mem::take(&mut table.ruled);
        if groups.is_empty() {
            let mut ruled: Vec<(String, Spread)> = ruled.into_iter().collect();
            ruled.sort_by(|a, b| a.0.cmp(&b.0));
            for (style, spread) in ruled {
                let areas = spread.into_areas();
                groups.push(self.style_rules(&style, areas, &mut unread));
            }
        }
        let mut priority = 0;
        for (areas, mut rules) in groups {
            rules.retain(Rule::is_whole);
            let last = rules.len().saturating_sub(1);
            for (i, rule) in rules.iter_mut().enumerate() {
                priority += 1;
                rule.priority = priority;
                rule.stops &= i < last;
            }
            if let Some(formats) = conditional_formats(&areas, &rules) {
                table.sheet.add(formats);
            }
        }
        self.write_validations(table, &mut unread);
        if unread > 0 {
            self.book
                .note("Some rules for cells could not be read and are left out.");
        }
        let mut more = Element::new("extLst");
        let charts = std::mem::take(&mut table.cell_charts);
        let charts = charts.iter().filter_map(|g| self.cell_charts(g)).collect();
        let own = bar_extension(&bars)
            .into_iter()
            .chain(chart_extension(charts));
        own.for_each(|e| more.push(e));
        table.sheet.add_list(more, false);
    }

    /// The rules that a style has in itself.
    fn style_rules(
        &mut self,
        style: &str,
        areas: Vec<Area>,
        unread: &mut usize,
    ) -> (Vec<Area>, Vec<Rule>) {
        let Some(own) = self.styles.find(super::styles::CELL, style).cloned() else {
            return (areas, Vec::new());
        };
        let to = first_cell(&areas);
        let mut rules = Vec::new();
        for map in own.all("map").take(MAX_RULES) {
            let from = map
                .attr("style:base-cell-address")
                .and_then(|a| self.formulas.cell(&a));
            let base = Base {
                from: from.unwrap_or(to),
                to,
            };
            let test = map.attr("style:condition").unwrap_or_default();
            let Some(mut rule) = self.read_test(&test, base) else {
                *unread += 1;
                continue;
            };
            if let Some(name) = map.attr("style:apply-style-name") {
                rule.change = self.looks.change(&name, &self.styles, self.book);
            }
            rule.stops = true;
            rules.push(rule);
        }
        (areas, rules)
    }

    fn write_validations(&mut self, table: &mut Table, unread: &mut usize) {
        let mut used: Vec<(String, Spread)> =
            std::mem::take(&mut table.validated).into_iter().collect();
        used.sort_by(|a, b| a.0.cmp(&b.0));
        let mut list = Element::new("dataValidations");
        for (name, spread) in used {
            let Some(own) = self.validations.get(&name).cloned() else {
                continue;
            };
            match self.read_validation(&own, spread.into_areas()) {
                Some(validation) => list.push(validation.element()),
                None => *unread += 1,
            }
        }
        table.sheet.add_list(list, true);
    }

    fn read_validation(&mut self, e: &Element, areas: Vec<Area>) -> Option<Validation> {
        let to = first_cell(&areas);
        let from = e
            .attr("table:base-cell-address")
            .and_then(|a| self.formulas.cell(&a));
        let base = Base {
            from: from.unwrap_or(to),
            to,
        };
        let mut out = Validation {
            areas,
            ..Validation::default()
        };
        let condition = e.attr("table:condition").unwrap_or_default();
        if !condition.trim().is_empty() {
            self.read_entry_test(without_notation(&condition), base, &mut out)?;
        }
        if e.flag("table:allow-empty-cell", true) {
            out.flags |= 1 << 8;
        }
        if e.attr("table:display-list").as_deref() == Some("none") {
            out.flags |= 1 << 9;
        }
        let message = |name: &str, most: usize| {
            let own = e.child(name)?;
            let lines: Vec<String> = own.all("p").map(Element::text).collect();
            let cut = |text: &str, most: usize| text.chars().take(most).collect::<String>();
            let title = own.attr("table:title").unwrap_or_default();
            Some((
                cut(&title, 32),
                cut(&lines.join("\n"), most),
                own.flag("table:display", false),
                own.attr("table:message-type"),
            ))
        };
        if let Some((title, text, is_shown, _)) = message("help-message", 255) {
            (out.prompt_title, out.prompt) = (title, text);
            out.flags |= u32::from(is_shown) << 18;
        }
        if let Some((title, text, is_shown, kind)) = message("error-message", 225) {
            (out.error_title, out.error) = (title, text);
            out.flags |= u32::from(is_shown) << 19;
            out.flags |= match kind.as_deref() {
                Some("warning") => 1 << 4,
                Some("information") => 2 << 4,
                _ => 0,
            };
        }
        Some(out)
    }

    /// Reads what an entry has to be, such as a whole number between two others.
    fn read_entry_test(&mut self, text: &str, base: Base, out: &mut Validation) -> Option<()> {
        let mut parts = text.splitn(2, " and ");
        let first = parts.next()?.trim();
        let (name, inside) = call(first).unwrap_or((first, ""));
        let kind = match name {
            "cell-content-is-whole-number" => 1,
            "cell-content-is-decimal-number" => 2,
            "cell-content-is-date" => 4,
            "cell-content-is-time" => 5,
            "cell-content-is-in-list" => {
                out.flags |= 3;
                out.formulas.push(self.entry_list(inside, base)?);
                return Some(());
            }
            "is-true-formula" => {
                out.flags |= 7;
                out.formulas.push(self.rule_formula(inside, base)?);
                return Some(());
            }
            _ if first.starts_with("cell-content-text-length") => 6,
            _ => 2,
        };
        out.flags |= kind;
        let test = match kind {
            6 => first
                .strip_prefix("cell-content-text-length-is-")
                .or_else(|| first.strip_prefix("cell-content-text-length()"))?,
            // A comparison without a kind is about numbers.
            2 if name != "cell-content-is-decimal-number" => first,
            _ => parts.next().unwrap_or(">=-1E+307"),
        };
        let rule = self.read_test(test, base)?;
        out.flags |= rule.operator.checked_sub(1)? << 20;
        out.formulas = rule.formulas;
        Some(())
    }

    fn entry_list(&mut self, inside: &str, base: Base) -> Option<String> {
        let items = arguments(inside, &[';', ',']);
        let texts: Vec<String> = items
            .iter()
            .filter_map(|i| literal(i).or_else(|| i.parse::<f64>().ok().map(|_| (*i).to_owned())))
            .collect();
        if texts.len() != items.len() {
            return self.rule_formula(inside, base);
        }
        let list = texts.join(",").replace('"', "\"\"");
        let fits =
            list.encode_utf16().count() <= MAX_LIST && !texts.iter().any(|t| t.contains(','));
        fits.then(|| format!("\"{list}\""))
    }

    /// A group of small charts, and its charts.
    fn cell_charts(&mut self, e: &Element) -> Option<(Element, Vec<Element>)> {
        let mut group = Element::new("x14:sparklineGroup");
        let get = |name: &str| e.attr(&format!("calcext:{name}"));
        for (name, attribute) in [("manual-max", "manualMax"), ("manual-min", "manualMin")] {
            if let Some(value) = e.number(&format!("calcext:{name}")) {
                group.set_attr(attribute, &value.to_string());
            }
        }
        if let Some(width) = get("line-width").and_then(|w| points(&w)) {
            group.set_attr("lineWeight", &width.clamp(0.0, 1_584.0).to_string());
        }
        match get("type").as_deref() {
            Some("column") => group.set_attr("type", "column"),
            Some("stacked") => group.set_attr("type", "stacked"),
            _ => {}
        }
        if let Some(kind) =
            get("display-empty-cells-as").filter(|k| matches!(k.as_str(), "gap" | "span"))
        {
            group.set_attr("displayEmptyCellsAs", &kind);
        }
        for (name, attribute) in [
            ("markers", "markers"),
            ("high", "high"),
            ("low", "low"),
            ("first", "first"),
            ("last", "last"),
            ("negative", "negative"),
            ("display-x-axis", "displayXAxis"),
            ("display-hidden", "displayHidden"),
        ] {
            if e.flag(&format!("calcext:{name}"), false) {
                group.set_attr(attribute, "1");
            }
        }
        for (name, attribute) in [
            ("min-axis-type", "minAxisType"),
            ("max-axis-type", "maxAxisType"),
        ] {
            if let Some(kind) = get(name).filter(|k| matches!(k.as_str(), "group" | "custom")) {
                group.set_attr(attribute, &kind);
            }
        }
        if e.flag("calcext:right-to-left", false) {
            group.set_attr("rightToLeft", "1");
        }
        for name in [
            "Series", "Negative", "Axis", "Markers", "First", "Last", "High", "Low",
        ] {
            let color = get(&format!("color-{}", name.to_lowercase())).and_then(|c| hex(&c));
            if let Some(color) = color {
                group.push(super::looks::rgb(color).element(&format!("x14:color{name}")));
            }
        }
        let mut charts = Vec::new();
        for chart in e.child("sparklines")?.elements().take(MAX_RULES) {
            let cell = chart
                .attr("calcext:cell-address")
                .and_then(|a| self.formulas.cell(&a));
            let data = chart
                .attr("calcext:data-range")
                .and_then(|r| self.formulas.ranges(&r));
            let Some((cell, data)) = cell.zip(data) else {
                continue;
            };
            charts.push(
                Element::new("x14:sparkline")
                    .with_child(Element::new("xm:f").with_text(&data))
                    .with_child(Element::new("xm:sqref").with_text(&cell_name(cell.0, cell.1))),
            );
        }
        Some((group, charts))
    }
}
