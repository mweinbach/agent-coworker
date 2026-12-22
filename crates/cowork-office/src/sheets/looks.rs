//! How cells look once table styles and conditional formats are added to their own style.

use std::cell::Cell as Shared;
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use super::formula::rewrite::copy_shift;
use super::formula::{Calculator, compare};
use super::model::{
    Area, Borders, Cell, CellFill, CondKind, CondRule, CondValue, Edge, LineStyle, Rgb, Sheet,
    Style, StyleChange, Table, Theme, Value, Workbook,
};
use super::numfmt::{self, Formatted};
use super::pivot::looks::PivotParts;
use super::styles::tint;

/// Cells one sheet's rules may read to find their lowest, highest, and repeated values.
const MAX_RULE_CELLS: u64 = 3_000_000;
const CALCULATION_BUDGET: u64 = 50_000_000;
const WHITE: Rgb = [255; 3];
const NEGATIVE_BAR: Rgb = [255, 0, 0];

/// A bar inside a cell. The ends are parts of the cell's width.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bar {
    pub start: f32,
    pub end: f32,
    pub color: Rgb,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum IconShape {
    /// Degrees up from pointing right.
    Arrow(f32),
    Circle,
    Flag,
    Triangle,
    Diamond,
    Check,
    Exclamation,
    Cross,
    /// How much of it is filled, from 0 to 1.
    Star(f32),
    Pie(f32),
    /// Filled bars or boxes out of a number of them.
    Bars(u8, u8),
    Boxes(u8),
    Dash,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Icon {
    pub shape: IconShape,
    pub color: Rgb,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CellLook {
    pub style: Style,
    pub text: Formatted,
    pub bar: Option<Bar>,
    pub icon: Option<Icon>,
}

/// What a rule needs to know about all of its cells.
enum Facts {
    None,
    Scale(Vec<(f64, Rgb)>),
    Bar(f64, f64),
    Icons(Vec<f64>),
    AtLeast(f64),
    AtMost(f64),
    Counts(HashMap<String, u32>),
}

struct Rule {
    /// Its place in the sheet's list.
    index: usize,
    bounds: Area,
    facts: Facts,
}

/// What the looks of cells depend on beyond the cells themselves. Finding it out reads every cell
/// that has a conditional format.
#[derive(Default)]
pub struct SheetFacts {
    rules: Vec<Rule>,
    tables: Vec<(usize, TableParts)>,
    pivots: Vec<(usize, PivotParts)>,
    notes: BTreeSet<String>,
}

pub struct Looks<'a> {
    pub book: &'a Workbook,
    index: usize,
    pub sheet: &'a Sheet,
    calculator: Calculator<'a>,
    facts: Arc<SheetFacts>,
}

fn key_of(value: &Value) -> Option<String> {
    match value {
        Value::Empty => None,
        Value::Number(v) => Some(numfmt::general(*v)),
        Value::Text(text) => Some(format!("\"{}", text.to_lowercase())),
        Value::Bool(v) => Some(v.to_string()),
        Value::Error(e) => Some(e.as_str().into()),
    }
}

/// The value at a part of a sorted list, between its two neighbors when it falls between them.
fn percentile(sorted: &[f64], part: f64) -> Option<f64> {
    let last = sorted.len().checked_sub(1)?;
    let at = part.clamp(0.0, 1.0) * last as f64;
    let (low, high) = (sorted[at as usize], sorted[(at as usize + 1).min(last)]);
    Some(low + (high - low) * at.fract())
}

fn is_true(value: Option<Value>) -> bool {
    match value {
        Some(Value::Bool(v)) => v,
        Some(Value::Number(v)) => v != 0.0,
        _ => false,
    }
}

impl<'a> Looks<'a> {
    pub fn new(book: &'a Workbook, index: usize) -> Self {
        let mut looks = Self::with_facts(book, index, Arc::default());
        looks.facts = Arc::new(looks.find_facts());
        looks
    }

    /// The looks of a sheet whose facts are known and still true.
    pub fn with_facts(book: &'a Workbook, index: usize, facts: Arc<SheetFacts>) -> Self {
        Self {
            book,
            index,
            sheet: &book.sheets[index],
            calculator: Calculator::new(book, CALCULATION_BUDGET),
            facts,
        }
    }

    pub fn into_facts(self) -> Arc<SheetFacts> {
        self.facts
    }

    /// What is left out, in plain words.
    pub fn notes(&self) -> &BTreeSet<String> {
        &self.facts.notes
    }

    fn find_facts(&self) -> SheetFacts {
        let mut found = SheetFacts::default();
        let room = Shared::new(MAX_RULE_CELLS);
        for (index, rule) in self.sheet.conditional.iter().enumerate() {
            let Some(bounds) = rule.areas.iter().copied().reduce(Area::union) else {
                continue;
            };
            match &rule.kind {
                CondKind::Other(_) => {
                    found
                        .notes
                        .insert("Some conditional formats are not shown.".into());
                }
                _ => match self.facts(rule, bounds, &room) {
                    Some(facts) => found.rules.push(Rule {
                        index,
                        bounds,
                        facts,
                    }),
                    None if room.get() == 0 => {
                        let note = "Some conditional formats cover too many cells to be shown.";
                        found.notes.insert(note.into());
                    }
                    None => {}
                },
            }
        }
        for (index, table) in self.sheet.tables.iter().enumerate() {
            let Some(name) = &table.style else { continue };
            match TableParts::named(name, &self.book.theme) {
                Some(parts) => found.tables.push((index, parts)),
                None => {
                    found
                        .notes
                        .insert(format!("The table style \"{name}\" is not shown."));
                }
            }
        }
        for (index, pivot) in self.sheet.pivots.iter().enumerate() {
            let Some(name) = &pivot.style.name else {
                continue;
            };
            match PivotParts::named(name, &self.book.theme) {
                Some(parts) => found.pivots.push((index, parts)),
                None => {
                    found
                        .notes
                        .insert(format!("The pivot table style \"{name}\" is not shown."));
                }
            }
        }
        found
    }

    fn rule(&self, rule: &Rule) -> &'a CondRule {
        &self.sheet.conditional[rule.index]
    }

    fn cells(&self, rule: &'a CondRule, room: &Shared<u64>) -> Option<Vec<&'a Value>> {
        let mut found = Vec::new();
        for area in &rule.areas {
            for (_, row) in self.sheet.rows.range(area.top..=area.bottom) {
                for (_, cell) in row.cells_in(area.left, area.right) {
                    room.set(room.get().checked_sub(1).or_else(|| {
                        room.set(0);
                        None
                    })?);
                    found.push(&cell.value);
                }
            }
        }
        Some(found)
    }

    fn numbers(&self, rule: &'a CondRule, room: &Shared<u64>) -> Option<Vec<f64>> {
        let cells = self.cells(rule, room)?;
        let mut numbers: Vec<f64> = cells.into_iter().filter_map(Value::as_number).collect();
        numbers.sort_by(f64::total_cmp);
        Some(numbers)
    }

    /// Reads the cells of a rule. None when the rule never applies or has too many cells.
    fn facts(&self, rule: &'a CondRule, bounds: Area, room: &Shared<u64>) -> Option<Facts> {
        let key = (self.index, bounds.top, bounds.left);
        let resolve = |value: &CondValue, sorted: &[f64]| -> Option<f64> {
            let (min, max) = (*sorted.first()?, *sorted.last()?);
            match value {
                CondValue::Min => Some(min),
                CondValue::Max => Some(max),
                CondValue::Number(v) => Some(*v),
                CondValue::Percent(p) => Some(min + (max - min) * p / 100.0),
                CondValue::Percentile(p) => percentile(sorted, p / 100.0),
                CondValue::Formula(formula) => self.calculator.value(key, formula)?.as_number(),
            }
        };
        match &rule.kind {
            CondKind::ColorScale(stops) => {
                let sorted = self.numbers(rule, room)?;
                let stops = stops.iter().map(|(v, c)| Some((resolve(v, &sorted)?, *c)));
                Some(Facts::Scale(stops.collect::<Option<_>>()?))
            }
            CondKind::DataBar { low, high, .. } => {
                let sorted = self.numbers(rule, room)?;
                let mut low_value = resolve(low, &sorted)?;
                let mut high_value = resolve(high, &sorted)?;
                // Bars start from zero, so that their length is in proportion.
                if *low == CondValue::Min {
                    low_value = low_value.min(0.0);
                }
                if *high == CondValue::Max {
                    high_value = high_value.max(0.0);
                }
                (high_value > low_value).then_some(Facts::Bar(low_value, high_value))
            }
            CondKind::IconSet { thresholds, .. } => {
                let sorted = self.numbers(rule, room)?;
                let limits = thresholds.iter().map(|t| resolve(t, &sorted));
                Some(Facts::Icons(limits.collect::<Option<_>>()?))
            }
            CondKind::Top {
                rank,
                percent,
                bottom,
            } => {
                let sorted = self.numbers(rule, room)?;
                let count = if *percent {
                    (sorted.len() * *rank as usize / 100).max(1)
                } else {
                    *rank as usize
                };
                let count = count.min(sorted.len()).checked_sub(1)?;
                Some(if *bottom {
                    Facts::AtMost(sorted[count])
                } else {
                    Facts::AtLeast(sorted[sorted.len() - 1 - count])
                })
            }
            CondKind::AboveAverage {
                above, deviations, ..
            } => {
                let sorted = self.numbers(rule, room)?;
                let count = sorted.len() as f64;
                let mean = sorted.iter().sum::<f64>() / count.max(1.0);
                let spread = sorted.iter().map(|v| (v - mean).powi(2)).sum::<f64>();
                let offset = if *deviations > 0 {
                    f64::from(*deviations) * (spread / (count - 1.0).max(1.0)).sqrt()
                } else {
                    0.0
                };
                Some(if *above {
                    Facts::AtLeast(mean + offset)
                } else {
                    Facts::AtMost(mean - offset)
                })
            }
            CondKind::Duplicates { .. } => {
                let mut counts = HashMap::new();
                for key in self.cells(rule, room)?.into_iter().filter_map(key_of) {
                    *counts.entry(key).or_default() += 1;
                }
                Some(Facts::Counts(counts))
            }
            _ => Some(Facts::None),
        }
    }

    /// The value a rule's formula has for one cell.
    fn value_for(&self, rule: &Rule, formula: &str, row: u32, col: u32) -> Option<Value> {
        let key = (self.index, row, col);
        let (down, right) = (row - rule.bounds.top, col - rule.bounds.left);
        if down == 0 && right == 0 {
            return self.calculator.value(key, formula);
        }
        let moved = copy_shift(formula, i64::from(down), i64::from(right));
        self.calculator.value(key, &moved)
    }

    fn matches(&self, rule: &Rule, row: u32, col: u32, value: &Value, shown: &str) -> bool {
        match (&self.rule(rule).kind, &rule.facts) {
            (CondKind::Expression(formula), _) => is_true(self.value_for(rule, formula, row, col)),
            (CondKind::CellIs(operator, formulas), _) => {
                let get = |i: usize| self.value_for(rule, formulas.get(i)?, row, col);
                let Some(first) = get(0) else { return false };
                if matches!(value, Value::Error(_)) || matches!(first, Value::Error(_)) {
                    return false;
                }
                let order = compare(value, &first);
                let between = || {
                    get(1).is_some_and(|second| {
                        let (low, high) = if compare(&first, &second).is_gt() {
                            (&second, &first)
                        } else {
                            (&first, &second)
                        };
                        compare(value, low).is_ge() && compare(value, high).is_le()
                    })
                };
                match operator.as_str() {
                    "lessThan" => order.is_lt(),
                    "lessThanOrEqual" => order.is_le(),
                    "equal" => order.is_eq(),
                    "notEqual" => order.is_ne(),
                    "greaterThanOrEqual" => order.is_ge(),
                    "greaterThan" => order.is_gt(),
                    "between" => between(),
                    "notBetween" => !between(),
                    _ => false,
                }
            }
            (CondKind::Text(operator, text), _) => {
                let (shown, text) = (shown.to_lowercase(), text.to_lowercase());
                match operator.as_str() {
                    "contains" => shown.contains(&text),
                    "notContains" => !shown.contains(&text),
                    "beginsWith" => shown.starts_with(&text),
                    _ => shown.ends_with(&text),
                }
            }
            (CondKind::Blanks(blank), _) => shown.trim().is_empty() == *blank,
            (CondKind::Errors(error), _) => matches!(value, Value::Error(_)) == *error,
            (
                CondKind::AboveAverage {
                    or_equal,
                    deviations,
                    ..
                },
                facts,
            ) => {
                let Some(v) = value.as_number() else {
                    return false;
                };
                let same = *or_equal || *deviations > 0;
                match facts {
                    Facts::AtLeast(limit) => v > *limit || (same && v == *limit),
                    Facts::AtMost(limit) => v < *limit || (same && v == *limit),
                    _ => false,
                }
            }
            (_, Facts::AtLeast(limit)) => value.as_number().is_some_and(|v| v >= *limit),
            (_, Facts::AtMost(limit)) => value.as_number().is_some_and(|v| v <= *limit),
            (CondKind::Duplicates { unique }, Facts::Counts(counts)) => {
                let count = key_of(value).and_then(|k| counts.get(&k)).copied();
                count.is_some_and(|c| (c == 1) == *unique)
            }
            _ => false,
        }
    }

    /// The look of a cell, or none when there is nothing to draw.
    pub fn at(&self, row: u32, col: u32) -> Option<CellLook> {
        let cell = self.sheet.cell(row, col);
        let number = self.sheet.style_at(row, col);
        let tables = &self.sheet.tables;
        let table = self
            .facts
            .tables
            .iter()
            .map(|(index, parts)| (&tables[*index], parts))
            .find(|t| t.0.area.contains(row, col));
        let rules = || {
            self.facts.rules.iter().filter(move |r| {
                let areas = &self.rule(r).areas;
                r.bounds.contains(row, col) && areas.iter().any(|a| a.contains(row, col))
            })
        };
        let pivot = self
            .facts
            .pivots
            .iter()
            .map(|(index, parts)| (&self.sheet.pivots[*index], parts))
            .find(|p| p.0.contains(row, col));
        if cell.is_none()
            && number == 0
            && table.is_none()
            && pivot.is_none()
            && rules().next().is_none()
        {
            return None;
        }
        let own = self.book.style(number);
        let mut style = own.clone();
        let table = table.map(|(table, parts)| parts.at(table, row, col));
        let under = table.or_else(|| pivot.map(|(pivot, parts)| parts.at(pivot, row, col)));
        if let Some(change) = under {
            let normal = &self.book.styles[0];
            // What the cell itself sets wins over the table.
            style.fill = style.fill.or(change.fill);
            if own.font.color == normal.font.color {
                style.font.color = change.color.or(style.font.color);
            }
            style.font.bold |= change.bold == Some(true);
            let (edges, under) = (&mut style.borders, change.borders);
            edges.left = edges.left.or(under.left);
            edges.right = edges.right.or(under.right);
            edges.top = edges.top.or(under.top);
            edges.bottom = edges.bottom.or(under.bottom);
        }
        let empty = Cell::default();
        let cell = cell.unwrap_or(&empty);
        let mut text = self.book.shown(cell);
        let mut bar = None;
        let mut icon = None;
        let mut hides_value = false;
        let mut changes: Vec<StyleChange> = Vec::new();
        for rule in rules() {
            let number = cell.value.as_number();
            let source = self.rule(rule);
            let applies = match (&source.kind, &rule.facts, number) {
                (_, Facts::Scale(stops), Some(v)) => {
                    changes.push(StyleChange {
                        fill: scale_color(stops, v).map(CellFill::Solid),
                        ..StyleChange::default()
                    });
                    true
                }
                (
                    CondKind::DataBar {
                        color, show_value, ..
                    },
                    Facts::Bar(low, high),
                    Some(v),
                ) => {
                    let part = |v: f64| ((v.clamp(*low, *high) - low) / (high - low)) as f32;
                    let (zero, end) = (part(0.0), part(v));
                    bar = bar.or(Some(Bar {
                        start: zero.min(end),
                        end: zero.max(end),
                        color: if v < 0.0 { NEGATIVE_BAR } else { *color },
                    }));
                    hides_value |= !show_value;
                    true
                }
                (
                    CondKind::IconSet {
                        name,
                        reverse,
                        show_value,
                        ..
                    },
                    Facts::Icons(limits),
                    Some(v),
                ) => {
                    let place = limits.iter().rposition(|l| v >= *l).unwrap_or(0);
                    let place = if *reverse {
                        limits.len() - 1 - place
                    } else {
                        place
                    };
                    icon = icon.or_else(|| Some(pick_icon(name, place, limits.len())));
                    hides_value |= !show_value;
                    true
                }
                _ => {
                    let matches = self.matches(rule, row, col, &cell.value, &text.text);
                    if matches {
                        changes.push(source.change.clone());
                    }
                    matches
                }
            };
            if applies && source.stop {
                break;
            }
        }
        // The first rule wins, so it is applied last.
        for change in changes.iter().rev() {
            change.apply(&mut style);
        }
        if changes.iter().any(|c| c.number_format.is_some()) {
            text = numfmt::format_value(&style.number_format, &cell.value, self.book.date1904);
        }
        if changes.iter().any(|c| c.color.is_some()) {
            text.color = None;
        }
        if hides_value {
            text = Formatted::default();
        }
        Some(CellLook {
            style,
            text,
            bar,
            icon,
        })
    }
}

fn scale_color(stops: &[(f64, Rgb)], value: f64) -> Option<Rgb> {
    let (first, last) = (stops.first()?, stops.last()?);
    if value <= first.0 {
        return Some(first.1);
    }
    let Some(pair) = stops.windows(2).find(|p| value <= p[1].0) else {
        return Some(last.1);
    };
    let (low, high) = (pair[0], pair[1]);
    let part = if high.0 > low.0 {
        (value - low.0) / (high.0 - low.0)
    } else {
        1.0
    };
    let mix = |i: usize| {
        let (a, b) = (f64::from(low.1[i]), f64::from(high.1[i]));
        (a + (b - a) * part).round() as u8
    };
    Some([mix(0), mix(1), mix(2)])
}

fn pick_icon(set: &str, place: usize, count: usize) -> Icon {
    const RED: Rgb = [0xE0, 0x3C, 0x31];
    const YELLOW: Rgb = [0xF2, 0xB2, 0x1B];
    const GREEN: Rgb = [0x3F, 0x9C, 0x46];
    const GRAY: Rgb = [0x80, 0x80, 0x80];
    const BLUE: Rgb = [0x3B, 0x76, 0xC0];
    let top = count.saturating_sub(1).max(1);
    let part = place as f32 / top as f32;
    let color = match place {
        0 => RED,
        p if p >= top => GREEN,
        _ => YELLOW,
    };
    let name = set.trim_start_matches(|c: char| c.is_ascii_digit());
    let (shape, color) = match name {
        "Arrows" => (IconShape::Arrow(part * 180.0 - 90.0), color),
        "ArrowsGray" => (IconShape::Arrow(part * 180.0 - 90.0), GRAY),
        "Flags" => (IconShape::Flag, color),
        "Signs" => {
            let shapes = [IconShape::Diamond, IconShape::Triangle, IconShape::Circle];
            (shapes[place.min(2)], color)
        }
        "Symbols" | "Symbols2" => {
            let shapes = [IconShape::Cross, IconShape::Exclamation, IconShape::Check];
            (shapes[place.min(2)], color)
        }
        "Stars" => (IconShape::Star(part), YELLOW),
        "Triangles" => {
            let shapes = [
                IconShape::Arrow(-90.0),
                IconShape::Dash,
                IconShape::Arrow(90.0),
            ];
            (shapes[place.min(2)], color)
        }
        "Rating" => (IconShape::Bars(place as u8 + 1, count as u8), BLUE),
        "Quarters" => (IconShape::Pie(1.0 - part), GRAY),
        "Boxes" => (IconShape::Boxes(place as u8), BLUE),
        "RedToBlack" => {
            let colors = [[0x26; 3], [0xA6; 3], [0xF4, 0xB1, 0x9C], RED];
            (IconShape::Circle, colors[place.min(3)])
        }
        _ if count == 4 && place == 0 => (IconShape::Circle, [0x26; 3]),
        _ if count == 4 && place == 1 => (IconShape::Circle, RED),
        _ => (IconShape::Circle, color),
    };
    Icon { shape, color }
}

/// The look of a built-in table style, in the parts that Excel's gallery shows.
#[derive(Default)]
struct TableParts {
    body: Option<Rgb>,
    stripe: Option<Rgb>,
    text: Option<Rgb>,
    header: Option<Rgb>,
    header_text: Option<Rgb>,
    header_edge: Option<Edge>,
    total: Option<Rgb>,
    total_text: Option<Rgb>,
    total_edge: Option<Edge>,
    /// Around the table: at the top and bottom, and at the sides.
    outside: (Option<Edge>, Option<Edge>),
    /// Between rows, and between columns.
    inside: (Option<Edge>, Option<Edge>),
    /// Whether the first and last column look like the header instead of only being bold.
    strong_columns: bool,
}

impl TableParts {
    fn named(name: &str, theme: &Theme) -> Option<Self> {
        if name.eq_ignore_ascii_case("none") {
            return Some(Self::default());
        }
        let name = name.strip_prefix("TableStyle")?;
        let digits = name.find(|c: char| c.is_ascii_digit())?;
        let (family, number) = (&name[..digits], name[digits..].parse::<usize>().ok()?);
        let count = match family {
            "Light" => 21,
            "Medium" => 28,
            "Dark" => 11,
            _ => return None,
        };
        let number = number.checked_sub(1).filter(|n| *n < count)?;
        let (kind, color) = (number / 7, number % 7);
        let dark = theme.colors[1];
        let gray = |amount: f64| tint(WHITE, -amount);
        let accent = if color == 0 {
            dark
        } else {
            theme.colors[3 + color]
        };
        let shade = |amount: f64| match (color, amount) {
            (0, a) if a > 0.7 => gray(0.15),
            (0, a) if a > 0.5 => gray(0.35),
            _ => tint(accent, amount),
        };
        let line = |style: LineStyle, color: Rgb| Some(Edge { style, color });
        let thin = line(LineStyle::Thin, accent);
        Some(match (family, kind) {
            ("Light", 0) => Self {
                stripe: Some(shade(0.8)),
                text: Some(if color == 0 {
                    dark
                } else {
                    tint(accent, -0.25)
                }),
                header_edge: thin,
                total_edge: thin,
                outside: (thin, None),
                ..Self::default()
            },
            ("Light", 1) => Self {
                header: Some(accent),
                header_text: Some(WHITE),
                total_edge: line(LineStyle::Double, accent),
                outside: (thin, thin),
                inside: (thin, None),
                ..Self::default()
            },
            ("Light", _) => Self {
                stripe: Some(shade(0.8)),
                header_edge: line(LineStyle::Medium, accent),
                total_edge: line(LineStyle::Double, accent),
                outside: (thin, thin),
                inside: (thin, thin),
                ..Self::default()
            },
            ("Medium", 0) => {
                let soft = line(LineStyle::Thin, shade(0.4));
                Self {
                    stripe: Some(shade(0.8)),
                    header: Some(accent),
                    header_text: Some(WHITE),
                    total_edge: line(LineStyle::Double, accent),
                    outside: (soft, soft),
                    inside: (soft, None),
                    ..Self::default()
                }
            }
            ("Medium", 1) => {
                let gap = line(LineStyle::Thin, WHITE);
                Self {
                    body: Some(shade(0.8)),
                    stripe: Some(shade(0.6)),
                    header: Some(accent),
                    header_text: Some(WHITE),
                    header_edge: line(LineStyle::Thick, WHITE),
                    total: Some(accent),
                    total_text: Some(WHITE),
                    total_edge: line(LineStyle::Thick, WHITE),
                    inside: (gap, gap),
                    strong_columns: true,
                    ..Self::default()
                }
            }
            ("Medium", 2) => {
                let strong = line(LineStyle::Medium, dark);
                Self {
                    stripe: Some(gray(0.15)),
                    header: Some(accent),
                    header_text: Some(WHITE),
                    header_edge: strong,
                    total_edge: line(LineStyle::Double, dark),
                    outside: (strong, None),
                    strong_columns: true,
                    ..Self::default()
                }
            }
            ("Medium", _) => {
                let soft = line(LineStyle::Thin, shade(0.4));
                Self {
                    body: Some(shade(0.8)),
                    stripe: Some(shade(0.6)),
                    total_edge: line(LineStyle::Medium, accent),
                    outside: (soft, soft),
                    inside: (soft, soft),
                    ..Self::default()
                }
            }
            (_, 0) => {
                let gap = line(LineStyle::Medium, WHITE);
                let body = if color == 0 { tint(dark, 0.45) } else { accent };
                Self {
                    body: Some(body),
                    stripe: Some(tint(body, -0.25)),
                    text: Some(WHITE),
                    header: Some(dark),
                    header_text: Some(WHITE),
                    header_edge: gap,
                    total: Some(tint(body, -0.5)),
                    total_text: Some(WHITE),
                    total_edge: gap,
                    ..Self::default()
                }
            }
            _ => {
                let (body, header) = match color {
                    0 => (None, dark),
                    n => (Some(theme.colors[2 + n * 2]), theme.colors[3 + n * 2]),
                };
                let shade = |amount: f64| match body {
                    Some(body) => tint(body, amount),
                    None if amount > 0.7 => gray(0.15),
                    None => gray(0.35),
                };
                Self {
                    body: Some(shade(0.8)),
                    stripe: Some(shade(0.6)),
                    header: Some(header),
                    header_text: Some(WHITE),
                    total_edge: line(LineStyle::Double, dark),
                    ..Self::default()
                }
            }
        })
    }

    fn at(&self, table: &Table, row: u32, col: u32) -> StyleChange {
        let area = table.area;
        let is_header = row < area.top + table.header_rows;
        let is_total = row + table.totals_rows > area.bottom;
        let mut borders = Borders {
            top: if row == area.top {
                self.outside.0
            } else {
                self.inside.0
            },
            bottom: if row == area.bottom {
                self.outside.0
            } else {
                self.inside.0
            },
            left: if col == area.left {
                self.outside.1
            } else {
                self.inside.1
            },
            right: if col == area.right {
                self.outside.1
            } else {
                self.inside.1
            },
            ..Borders::default()
        };
        if is_header {
            borders.bottom = self.header_edge.or(borders.bottom);
            return StyleChange {
                bold: Some(true),
                color: self.header_text.or(self.text),
                fill: self.header.or(self.body).map(CellFill::Solid),
                borders,
                ..StyleChange::default()
            };
        }
        if is_total {
            borders.top = self.total_edge.or(borders.top);
            return StyleChange {
                bold: Some(true),
                color: self.total_text.or(self.text),
                fill: self.total.or(self.body).map(CellFill::Solid),
                borders,
                ..StyleChange::default()
            };
        }
        let is_strong =
            (table.first_column && col == area.left) || (table.last_column && col == area.right);
        if is_strong && self.strong_columns {
            return StyleChange {
                bold: Some(true),
                color: self.header_text,
                fill: self.header.map(CellFill::Solid),
                borders,
                ..StyleChange::default()
            };
        }
        let on_stripe = (table.row_stripes
            && (row - area.top - table.header_rows).is_multiple_of(2))
            || (table.col_stripes && (col - area.left).is_multiple_of(2));
        let fill = if on_stripe {
            self.stripe.or(self.body)
        } else {
            self.body
        };
        StyleChange {
            bold: is_strong.then_some(true),
            color: self.text,
            fill: fill.map(CellFill::Solid),
            borders,
            ..StyleChange::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sheets::model::{ErrorKind, FileKind};

    fn book(rules: Vec<(&str, CondKind)>) -> Workbook {
        let mut book = Workbook::new(FileKind::Xlsx);
        let mut sheet = Sheet::default();
        for (row, v) in [1.0, 2.0, 3.0, 4.0, 4.0].into_iter().enumerate() {
            sheet.cell_mut(row as u32, 0).value = Value::Number(v);
        }
        sheet.cell_mut(0, 1).value = Value::text("Late order");
        sheet.cell_mut(1, 1).value = Value::Error(ErrorKind::Na);
        for (i, (area, kind)) in rules.into_iter().enumerate() {
            sheet.conditional.push(CondRule {
                areas: vec![Area::parse(area).unwrap()],
                kind,
                priority: i as i64,
                stop: false,
                change: StyleChange {
                    fill: Some(CellFill::Solid([i as u8 + 1; 3])),
                    ..StyleChange::default()
                },
            });
        }
        book.sheets.push(sheet);
        book
    }

    fn filled(kind: CondKind, area: &str) -> Vec<u32> {
        let book = book(vec![(area, kind)]);
        let looks = Looks::new(&book, 0);
        let area = Area::parse(area).unwrap();
        (area.top..=area.bottom)
            .filter(|r| {
                looks
                    .at(*r, area.left)
                    .is_some_and(|l| l.style.fill.is_some())
            })
            .map(|r| r + 1)
            .collect()
    }

    #[test]
    fn rules_pick_the_right_cells() {
        let is = |op: &str, formulas: &[&str]| {
            CondKind::CellIs(op.into(), formulas.iter().map(|f| (*f).into()).collect())
        };
        let cases = [
            (is("greaterThan", &["2"]), vec![3, 4, 5]),
            (is("between", &["3", "2"]), vec![2, 3]),
            (is("equal", &["$A$4"]), vec![4, 5]),
            (CondKind::Expression("A1>A2-0.5".into()), vec![4, 5]),
            (
                CondKind::Top {
                    rank: 2,
                    percent: false,
                    bottom: false,
                },
                vec![4, 5],
            ),
            (
                CondKind::Top {
                    rank: 40,
                    percent: true,
                    bottom: true,
                },
                vec![1, 2],
            ),
            (
                CondKind::AboveAverage {
                    above: true,
                    or_equal: false,
                    deviations: 0,
                },
                vec![3, 4, 5],
            ),
            (CondKind::Duplicates { unique: false }, vec![4, 5]),
            (CondKind::Duplicates { unique: true }, vec![1, 2, 3]),
        ];
        for (kind, rows) in cases {
            assert_eq!(filled(kind.clone(), "A1:A5"), rows, "{kind:?}");
        }
        assert_eq!(
            filled(CondKind::Text("contains".into(), "LATE".into()), "B1:B3"),
            [1]
        );
        assert_eq!(filled(CondKind::Errors(true), "B1:B3"), [2]);
        assert_eq!(filled(CondKind::Blanks(true), "B1:B3"), [3]);
    }

    #[test]
    fn the_first_rule_wins_and_stop_ends_the_list() {
        let all = || CondKind::Expression("TRUE".into());
        let mut book = book(vec![("A1:A5", all()), ("A1:A5", all())]);
        book.sheets[0].conditional[1].change.bold = Some(true);
        let look = |book: &Workbook| Looks::new(book, 0).at(0, 0).unwrap().style;
        assert_eq!(look(&book).fill, Some(CellFill::Solid([1; 3])));
        assert!(look(&book).font.bold);
        book.sheets[0].conditional[0].stop = true;
        assert!(!look(&book).font.bold);
    }

    #[test]
    fn scales_bars_and_icons_follow_the_values() {
        let book = book(vec![
            (
                "A1:A5",
                CondKind::ColorScale(vec![(CondValue::Min, [0; 3]), (CondValue::Max, [240; 3])]),
            ),
            (
                "A1:A5",
                CondKind::DataBar {
                    low: CondValue::Min,
                    high: CondValue::Max,
                    color: [9; 3],
                    show_value: true,
                },
            ),
            (
                "A1:A5",
                CondKind::IconSet {
                    name: "3Arrows".into(),
                    thresholds: vec![
                        CondValue::Percent(0.0),
                        CondValue::Percent(33.0),
                        CondValue::Percent(67.0),
                    ],
                    reverse: false,
                    show_value: false,
                },
            ),
        ]);
        let look = Looks::new(&book, 0).at(1, 0).unwrap();
        assert_eq!(look.style.fill, Some(CellFill::Solid([80; 3])));
        assert_eq!(
            look.bar,
            Some(Bar {
                start: 0.0,
                end: 0.5,
                color: [9; 3]
            })
        );
        assert_eq!(look.icon.unwrap().shape, IconShape::Arrow(0.0));
        assert_eq!(look.text.text, "");
    }

    #[test]
    fn table_styles_stay_below_the_style_of_the_cell() {
        let mut book = book(vec![]);
        book.styles.push(Style {
            fill: Some(CellFill::Solid([7; 3])),
            ..Style::default()
        });
        let sheet = &mut book.sheets[0];
        sheet.cell_mut(1, 0).style = 1;
        sheet.tables.push(Table {
            area: Area::parse("A1:B5").unwrap(),
            header_rows: 1,
            row_stripes: true,
            style: Some("TableStyleMedium2".into()),
            ..Table::default()
        });
        let looks = Looks::new(&book, 0);
        let header = looks.at(0, 0).unwrap().style;
        assert_eq!(header.fill, Some(CellFill::Solid(book.theme.colors[4])));
        assert!(header.font.bold && header.font.color == Some(WHITE));
        assert_eq!(
            looks.at(1, 0).unwrap().style.fill,
            Some(CellFill::Solid([7; 3]))
        );
        assert!(looks.at(1, 1).unwrap().style.fill.is_some());
        assert_eq!(looks.at(2, 1).unwrap().style.fill, None);
        for family in [("Light", 21), ("Medium", 28), ("Dark", 11)] {
            for n in 1..=family.1 {
                assert!(
                    TableParts::named(&format!("TableStyle{}{n}", family.0), &book.theme).is_some()
                );
            }
        }
        assert!(TableParts::named("Mine", &book.theme).is_none());
    }
}
