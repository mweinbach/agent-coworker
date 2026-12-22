//! Forms of the panel for settings that need more than one answer: filters, sorting by one column,
//! groups, comparisons, and calculations.

use std::collections::HashMap;
use std::sync::Arc;

use cowork_office::sheets::pivot::filter::{FilterWish, Period, date_text, has_dates};
use cowork_office::sheets::pivot::{
    Axis, BaseItem, Compare, GroupBy, GroupKind, Order, Pivot, ShowAs, Steps, words,
};
use rune::{El, TextEdit, Tx, col};
use rune_kit::Kit;
use serde_json::{Map, Value, json};

use super::menus::SHOWN_AS;
use super::panel::{hint, labeled};
use super::{Choice, Place, Task, finish_form, names, open, view_mut};
use crate::state::AppState;
use crate::theme::ThemeTokens;
use crate::views::base::{FilledField, MenuRow, SelectTrigger, checkbox_label};
use crate::views::preview::sheet::Menu;

/// Items that a question offers. The agent can choose among more.
const MAX_ITEMS: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Filter,
    /// The order by the values of one column or row.
    Sort,
    Group,
    /// What one of the values is compared with.
    Compare(usize),
    CalculatedField,
    CalculatedItem,
}

/// The answers so far. Which questions there are follows from them.
pub(super) struct Form {
    pub pivot: Arc<Pivot>,
    pub kind: Kind,
    pub field: usize,
    picks: HashMap<String, Value>,
    /// What is typed, in the order of [`TEXTS`].
    texts: [TextEdit; TEXTS.len()],
}

/// The questions that are answered by typing.
const TEXTS: [&str; 8] = [
    "value", "and", "count", "by", "start", "end", "name", "formula",
];

enum Ask {
    /// One of several answers, by the name that people see.
    Pick(Vec<(String, Value)>),
    /// Typed text by its place in [`TEXTS`], with an example.
    Text(usize, &'static str),
    Check,
}

struct Question {
    name: String,
    label: String,
    ask: Ask,
}

fn pick(name: &str, label: &str, options: Vec<(String, Value)>) -> Question {
    Question {
        name: name.into(),
        label: label.into(),
        ask: Ask::Pick(options),
    }
}

fn typed(name: &str, label: &str, example: &'static str) -> Question {
    Question {
        name: name.into(),
        label: label.into(),
        ask: Ask::Text(TEXTS.iter().position(|t| *t == name).unwrap_or(0), example),
    }
}

fn options<const N: usize>(all: [(&str, &str); N]) -> Vec<(String, Value)> {
    all.map(|(label, name)| (label.to_owned(), json!(name)))
        .to_vec()
}

/// How people read a comparison of dates.
fn date_words(compare: Compare) -> &'static str {
    match compare {
        Compare::Less => "is before",
        Compare::LessOrEqual => "is on or before",
        Compare::Greater => "is after",
        Compare::GreaterOrEqual => "is on or after",
        other => other.words(),
    }
}

/// The items of a field that the pivot table shows.
fn items(pivot: &Pivot, field: usize) -> Vec<(String, Value)> {
    let own = pivot.fields[field].items.iter();
    own.filter(|i| !i.gone && !i.hidden)
        .take(MAX_ITEMS)
        .map(|i| pivot.item_name(field, i))
        .map(|name| (name.clone(), json!(name)))
        .collect()
}

fn fields_on(axis: &[Axis]) -> Vec<usize> {
    let field = |a: &Axis| match a {
        Axis::Field(field) => Some(*field),
        Axis::Values => None,
    };
    axis.iter().filter_map(field).collect()
}

/// The fields across from a field: those in the columns for one in the rows.
pub(super) fn across(pivot: &Pivot, field: usize) -> Vec<usize> {
    fields_on(if pivot.rows.contains(&Axis::Field(field)) {
        &pivot.columns
    } else {
        &pivot.rows
    })
}

/// The field with the values that a field groups, or itself.
fn base_of(pivot: &Pivot, field: usize) -> usize {
    let group = pivot.cache.fields[field].group.as_ref();
    group.map_or(field, |g| g.base)
}

fn steps_of(pivot: &Pivot, field: usize) -> Option<&Steps> {
    match &pivot.cache.fields[field].group.as_ref()?.kind {
        GroupKind::Steps(steps) => Some(steps),
        GroupKind::Picked(_) => None,
    }
}

const FILTERS: [(&str, &str); 5] = [
    ("Name", "label"),
    ("Date", "date"),
    ("Value", "value"),
    ("Largest", "top"),
    ("Smallest", "bottom"),
];
const RANKS: [(&str, &str); 3] = [
    ("Number of items", "count"),
    ("Percent of the total", "percent"),
    ("Items that add up to", "sum"),
];
const NEW: &str = "";

impl Form {
    pub fn new(pivot: Arc<Pivot>, kind: Kind, field: usize) -> Self {
        let mut form = Self {
            pivot,
            kind,
            field,
            picks: HashMap::new(),
            texts: Default::default(),
        };
        form.start();
        form
    }

    fn set(&mut self, name: &str, value: Value) {
        self.picks.insert(name.into(), value);
    }

    fn write(&mut self, name: &str, text: impl AsRef<str>) {
        if let Some(at) = TEXTS.iter().position(|t| *t == name) {
            self.texts[at] = TextEdit::new(text.as_ref());
        }
    }

    /// Fills in how things are now.
    fn start(&mut self) {
        let pivot = self.pivot.clone();
        match self.kind {
            Kind::Filter => {
                let Some(own) = pivot.filters.iter().find(|f| f.field == self.field) else {
                    let by = if has_dates(&pivot, self.field) {
                        "date"
                    } else {
                        "label"
                    };
                    self.set("kind", json!(by));
                    return;
                };
                let own = FilterWish::of(&pivot, own);
                self.set("kind", json!(own.by));
                self.set("is", json!(own.is));
                self.set("of", json!(own.of));
                let ends = [("value", own.value), ("and", own.and)];
                for (name, label) in ends {
                    if let Some(label) = label {
                        self.write(name, label.text());
                    }
                }
                let ranks = [
                    ("count", own.count),
                    ("percent", own.percent),
                    ("sum", own.sum),
                ];
                for (name, size) in ranks {
                    if let Some(size) = size {
                        self.set("unit", json!(name));
                        self.write("count", size.to_string());
                    }
                }
            }
            Kind::Sort => {
                let own = &pivot.fields[self.field];
                let is_up = own.order == Order::Ascending && own.order_by.is_some();
                self.set(
                    "order",
                    json!(if is_up { "ascending" } else { "descending" }),
                );
                if let Some(data) = own.order_by.and_then(|by| pivot.data.get(by)) {
                    self.set("of", json!(&*data.name));
                }
                for (field, item) in &own.order_in {
                    let mut all = pivot.fields[*field].items.iter();
                    if let Some(item) = all.find(|i| i.item == *item) {
                        let name = pivot.item_name(*field, item);
                        self.set(&format!("in-{field}"), json!(name));
                    }
                }
            }
            Kind::Group => {
                let base = base_of(&pivot, self.field);
                let is_same = |f: &usize| base_of(&pivot, *f) == base;
                let placed = (0..pivot.fields.len()).filter(|f| pivot.is_on_axis(*f));
                for steps in placed.filter(is_same).filter_map(|f| steps_of(&pivot, f)) {
                    self.set(steps.by.name(), json!(true));
                    if steps.interval > 1.0 || steps.by == GroupBy::Range {
                        self.write("by", steps.interval.to_string());
                    }
                    let is_date = steps.by != GroupBy::Range;
                    let end = |v: f64| {
                        if is_date {
                            date_text(v, pivot.date1904).text()
                        } else {
                            v.to_string()
                        }
                    };
                    if !steps.auto_start {
                        self.write("start", end(steps.start));
                    }
                    if !steps.auto_end {
                        self.write("end", end(steps.end));
                    }
                }
            }
            Kind::Compare(at) => {
                let Some(own) = pivot.data.get(at) else {
                    return;
                };
                self.set("show_as", json!(own.show_as.op_name()));
                if own.show_as.needs_field() && own.base_field < pivot.fields.len() {
                    self.set("base_field", json!(&*pivot.field_name(own.base_field)));
                }
                let item = match own.base_item {
                    BaseItem::Previous => Some("previous".to_owned()),
                    BaseItem::Next => Some("next".to_owned()),
                    BaseItem::Item(item) => pivot.fields.get(own.base_field).and_then(|f| {
                        let item = f.items.iter().find(|i| i.item == item)?;
                        Some(pivot.item_name(own.base_field, item))
                    }),
                };
                self.set("base_item", json!(item));
            }
            Kind::CalculatedField | Kind::CalculatedItem => {}
        }
    }

    /// The answer to a question with fixed answers: the chosen one, or else the first.
    fn answer(&self, name: &str, options: &[(String, Value)]) -> Value {
        let own = self.picks.get(name);
        let own = own.filter(|own| options.iter().any(|o| o.1 == **own));
        own.or(options.first().map(|o| &o.1))
            .cloned()
            .unwrap_or_default()
    }

    /// The answer to one of the questions, as text.
    fn picked(&self, questions: &[Question], name: &str) -> String {
        let own = questions.iter().find(|q| q.name == name);
        let own = own.and_then(|q| match &q.ask {
            Ask::Pick(options) => self.answer(name, options).as_str().map(str::to_owned),
            _ => None,
        });
        own.unwrap_or_default()
    }

    fn text(&self, name: &str) -> &str {
        let at = TEXTS.iter().position(|t| *t == name);
        at.map_or("", |at| self.texts[at].text.trim())
    }

    fn is_checked(&self, name: &str) -> bool {
        self.picks.get(name) == Some(&json!(true))
    }

    /// The calculated fields or items that are there, with their formulas.
    fn calculated(&self) -> Vec<(String, String)> {
        let cache = &self.pivot.cache;
        if self.kind == Kind::CalculatedField {
            let fields = cache.fields.iter();
            return fields
                .filter_map(|f| Some((f.name.to_string(), f.formula.clone()?)))
                .collect();
        }
        let own = cache.calculated.iter().filter(|c| c.field == self.field);
        own.filter_map(|own| {
            let mut items = self.pivot.fields[self.field].items.iter();
            let item = items.find(|i| i.item == own.item)?;
            Some((self.pivot.item_name(self.field, item), own.formula.clone()))
        })
        .collect()
    }

    fn questions(&self) -> Vec<Question> {
        let pivot = &*self.pivot;
        let values: Vec<(String, Value)> = pivot
            .data
            .iter()
            .map(|d| (d.name.to_string(), json!(&*d.name)))
            .collect();
        let of = |label: &str| (values.len() > 1).then(|| pick("of", label, values.clone()));
        match self.kind {
            Kind::Filter => {
                let kinds = FILTERS.iter().filter(|(_, name)| match *name {
                    "label" => true,
                    "date" => has_dates(pivot, self.field),
                    _ => !values.is_empty(),
                });
                let kinds: Vec<(String, Value)> = kinds
                    .map(|(label, name)| ((*label).to_owned(), json!(name)))
                    .collect();
                let by = self.answer("kind", &kinds);
                let mut all = vec![pick("kind", "Filter by", kinds)];
                let by = by.as_str().unwrap_or_default();
                if matches!(by, "top" | "bottom") {
                    all.extend(of("Value"));
                    all.push(pick("unit", "How many", options(RANKS)));
                    all.push(typed("count", "Number", "10"));
                    return all;
                }
                if by == "value" {
                    all.extend(of("Value"));
                }
                let is_text = by == "label";
                let compares = Compare::all().filter(|c| is_text || !c.is_about_text());
                let name = |c: Compare| {
                    let words = if by == "date" {
                        date_words(c)
                    } else {
                        c.words()
                    };
                    (words.to_owned(), json!(c.op_name()))
                };
                let mut ways: Vec<(String, Value)> = compares.map(name).collect();
                if by == "date" {
                    let period = |p: Period| (format!("is {}", in_words(p)), json!(p.op_name()));
                    ways.extend(Period::all().map(period));
                }
                let way = self.answer("is", &ways);
                all.push(pick("is", "Condition", ways));
                let way = way.as_str().unwrap_or_default();
                let Some(compare) = Compare::all().find(|c| c.op_name() == way) else {
                    return all;
                };
                let (label, example) = match by {
                    "date" => ("Date", "2026-01-31"),
                    "value" => ("Number", "100"),
                    _ => ("Text", "A"),
                };
                all.push(typed("value", label, example));
                if compare.is_range() {
                    all.push(typed("and", "And", example));
                }
                all
            }
            Kind::Sort => {
                let orders = [
                    ("Largest first", "descending"),
                    ("Smallest first", "ascending"),
                ];
                let mut all = vec![pick("order", "Order", options(orders))];
                all.extend(of("Value"));
                for (level, field) in across(pivot, self.field).into_iter().enumerate() {
                    let mut choices = items(pivot, field);
                    if level > 0 {
                        choices.insert(0, ("Total".into(), Value::Null));
                    }
                    let name = format!("in-{field}");
                    let is_total = self.answer(&name, &choices).is_null();
                    all.push(pick(&name, &pivot.field_name(field), choices));
                    // Inside a total there is nothing more to choose.
                    if is_total {
                        break;
                    }
                }
                all
            }
            Kind::Group if has_dates(pivot, self.field) => {
                let units = GroupBy::NAMES[1..].iter().rev();
                let mut all: Vec<Question> = units
                    .map(|(name, _)| Question {
                        name: (*name).to_owned(),
                        label: format!("{}{}", name[..1].to_uppercase(), &name[1..]),
                        ask: Ask::Check,
                    })
                    .collect();
                if self.units() == ["days"] {
                    all.push(typed("by", "Days in a group", "1"));
                }
                all.push(typed("start", "From this day", "The first one"));
                all.push(typed("end", "Before this day", "After the last one"));
                all
            }
            Kind::Group => vec![
                typed("by", "Size of each step", "10"),
                typed("start", "From", "The smallest one"),
                typed("end", "To", "The largest one"),
            ],
            Kind::Compare(_) => {
                let ways: Vec<(String, Value)> = SHOWN_AS
                    .iter()
                    .map(|(show, label)| ((*label).to_owned(), json!(show.op_name())))
                    .collect();
                let way = self.answer("show_as", &ways);
                let mut all = vec![pick("show_as", "Show as", ways)];
                let mut shown = SHOWN_AS.iter().map(|s| s.0);
                let shown = shown.find(|s| way == s.op_name());
                let shown = shown.unwrap_or(ShowAs::Normal);
                if !shown.needs_field() {
                    return all;
                }
                let mut fields = fields_on(&pivot.rows);
                fields.extend(fields_on(&pivot.columns));
                let choices: Vec<(String, Value)> = fields
                    .iter()
                    .map(|f| pivot.field_name(*f).to_string())
                    .map(|name| (name.clone(), json!(name)))
                    .collect();
                let along = self.answer("base_field", &choices);
                all.push(pick("base_field", "Along", choices));
                let along = along.as_str().and_then(|name| pivot.field(name));
                if let Some(field) = along.filter(|_| shown.needs_item()) {
                    let ends = [("The one before", "previous"), ("The one after", "next")];
                    let mut choices = options(ends);
                    choices.extend(items(pivot, field));
                    all.push(pick("base_item", "Compared with", choices));
                }
                all
            }
            Kind::CalculatedField | Kind::CalculatedItem => {
                let known = self.calculated();
                let mut all = Vec::new();
                if !known.is_empty() {
                    let mut choices = vec![("New".to_owned(), json!(NEW))];
                    choices.extend(known.into_iter().map(|k| (k.0.clone(), json!(k.0))));
                    all.push(pick("which", "Change", choices));
                }
                if self.picked(&all, "which") == NEW {
                    all.push(typed("name", "Name", "Margin"));
                }
                let (label, example) = if self.kind == Kind::CalculatedField {
                    ("Formula with other fields", "=Sales-Costs")
                } else {
                    ("Formula with other items", "=North+South")
                };
                all.push(typed("formula", label, example));
                all
            }
        }
    }

    /// The units of time that are checked, from the smallest to the largest.
    fn units(&self) -> Vec<&'static str> {
        let units = GroupBy::NAMES[1..].iter().map(|n| n.0);
        units.filter(|name| self.is_checked(name)).collect()
    }

    pub fn title(&self) -> String {
        let name = |field: usize| self.pivot.field_name(field).to_string();
        match self.kind {
            Kind::Filter => format!("Filter {}", name(self.field)),
            Kind::Sort => format!("Sort {}", name(self.field)),
            Kind::Group => format!("Group {}", name(self.field)),
            Kind::Compare(at) => {
                let own = self.pivot.data.get(at);
                own.map_or_else(String::new, |d| d.name.to_string())
            }
            Kind::CalculatedField => "Calculated field".into(),
            Kind::CalculatedItem => format!("Calculated item of {}", name(self.field)),
        }
    }

    fn number(&self, name: &str) -> Result<f64, String> {
        let text = self.text(name);
        let number: Option<f64> = text.parse().ok().filter(|v: &f64| v.is_finite());
        number.ok_or_else(|| match text {
            "" => "Type a number.".into(),
            _ => format!("\"{text}\" is not a number."),
        })
    }

    /// The settings that the answers ask for.
    pub fn wish(&self) -> Result<Value, String> {
        let pivot = &*self.pivot;
        let questions = self.questions();
        let picked = |name: &str| self.picked(&questions, name);
        let field = || pivot.field_name(self.field).to_string();
        let sets = |settings: Value| json!({"fields": {field(): settings}});
        let of = || match pivot.data.len() {
            1 => json!(&*pivot.data[0].name),
            _ => json!(picked("of")),
        };
        Ok(match self.kind {
            Kind::Filter => {
                let by = picked("kind");
                let mut own = json!({"by": by});
                if matches!(&*by, "top" | "bottom") {
                    own[picked("unit")] = json!(self.number("count")?);
                } else {
                    own["is"] = json!(picked("is"));
                    for name in ["value", "and"] {
                        if questions.iter().any(|q| q.name == name) {
                            if self.text(name).is_empty() && by != "label" {
                                return Err(format!(
                                    "Type a {} to compare with.",
                                    if by == "date" { "date" } else { "number" }
                                ));
                            }
                            own[name] = json!(self.text(name));
                        }
                    }
                }
                let is_by_value = !matches!(&*by, "label" | "date");
                if is_by_value {
                    own["of"] = of();
                }
                // A field can have a filter of each kind, and this form is about one of them.
                let others = pivot.filters.iter().filter(|f| f.field == self.field);
                let others = others.filter(|f| f.kind.needs_value() != is_by_value);
                let mut all: Vec<Value> = others.map(|f| json!(FilterWish::of(pivot, f))).collect();
                all.push(own);
                sets(json!({"filter": all}))
            }
            Kind::Sort => {
                let mut within = Map::new();
                for field in across(pivot, self.field) {
                    let item = picked(&format!("in-{field}"));
                    if item.is_empty() {
                        break;
                    }
                    within.insert(pivot.field_name(field).to_string(), json!(item));
                }
                sets(json!({"sort": picked("order"), "sort_by": of(), "sort_in": within}))
            }
            Kind::Group => {
                let mut own = Map::new();
                if has_dates(pivot, self.field) {
                    let units = self.units();
                    if units.is_empty() {
                        return Err("Choose at least one unit of time.".into());
                    }
                    let is_days = units == ["days"] && !self.text("by").is_empty();
                    let days = if is_days { self.number("by")? } else { 1.0 };
                    let by = if days > 1.0 {
                        json!(days)
                    } else {
                        json!(units)
                    };
                    own.insert("by".into(), by);
                } else {
                    own.insert("by".into(), json!(self.number("by")?));
                }
                for name in ["start", "end"] {
                    if !self.text(name).is_empty() {
                        own.insert(name.into(), json!(self.text(name)));
                    }
                }
                sets(json!({"group": own}))
            }
            Kind::Compare(at) => {
                let mut own = json!({"show_as": picked("show_as")});
                for name in ["base_field", "base_item"] {
                    if questions.iter().any(|q| q.name == name) {
                        own[name] = json!(picked(name));
                    }
                }
                return super::value_wish(pivot, at, own).ok_or_else(String::new);
            }
            Kind::CalculatedField | Kind::CalculatedItem => {
                let known = picked("which");
                let is_new = known == NEW;
                let name = if is_new {
                    self.text("name").to_owned()
                } else {
                    known
                };
                if name.is_empty() {
                    return Err("Type a name.".into());
                }
                let own = json!({"calculated": {&name: self.text("formula")}});
                if self.kind == Kind::CalculatedItem {
                    return Ok(sets(own));
                }
                let mut own = own;
                // A new one is there to be seen.
                if is_new {
                    let mut values = names(pivot, Place::Values);
                    values.push(name);
                    own["values"] = json!(values);
                }
                own
            }
        })
    }

    /// The button that takes away what the form is about, when it is there.
    pub fn removal(&self) -> Option<(&'static str, Value)> {
        let field = self.pivot.field_name(self.field).to_string();
        let sets = |settings: Value| json!({"fields": {&field: settings}});
        match self.kind {
            Kind::Filter => {
                let mut own = self.pivot.filters.iter();
                let has = own.any(|f| f.field == self.field);
                has.then(|| ("Remove filter", sets(json!({"filter": null}))))
            }
            Kind::Group => {
                let is_grouped = self.pivot.cache.fields[self.field].group.is_some();
                is_grouped.then(|| ("Ungroup", sets(json!({"group": null}))))
            }
            Kind::CalculatedField | Kind::CalculatedItem => {
                let name = self.picked(&self.questions(), "which");
                let own = json!({"calculated": {&name: null}});
                let is_field = self.kind == Kind::CalculatedField;
                (name != NEW).then(|| ("Remove", if is_field { own } else { sets(own) }))
            }
            Kind::Sort | Kind::Compare(_) => None,
        }
    }

    /// Takes an answer to one of the questions with fixed answers.
    fn choose(&mut self, name: String, answer: Value) {
        // The formula that is there is what gets changed.
        if name == "which" {
            let known = self.calculated();
            let own = known.into_iter().find(|k| answer == *k.0);
            self.write(
                "formula",
                own.map_or_else(String::new, |o| format!("={}", o.1)),
            );
        }
        self.picks.insert(name, answer);
    }

    /// The filters of the field in words.
    fn note(&self) -> Option<String> {
        let own = self.pivot.filters.iter().filter(|f| f.field == self.field);
        let own: Vec<String> = own.map(|f| words::filter(&self.pivot, f)).collect();
        (self.kind == Kind::Filter && !own.is_empty())
            .then(|| format!("Now each item {}.", own.join(" and ")))
    }
}

fn in_words(period: Period) -> String {
    match period {
        Period::Today | Period::Yesterday | Period::Tomorrow => period.words().into(),
        _ => format!("in {}", period.words()),
    }
}

fn form_mut(s: &mut AppState) -> Option<&mut Form> {
    match view_mut(s)?.pivots.task.as_mut() {
        Some(Task::Form(form)) => Some(form),
        _ => None,
    }
}

fn key(name: &str) -> String {
    format!("sheet-pivot-ask-{name}")
}

/// Opens a form about a field, or about the whole pivot table.
pub(super) fn ask(s: &mut AppState, kind: Kind, field: usize, tx: &mut Tx) {
    let Some(v) = view_mut(s) else { return };
    v.menu = None;
    let Some(pivot) = v.pivot().cloned() else {
        return;
    };
    let form = Form::new(pivot, kind, field);
    let first = form.questions();
    let first = first.iter().find(|q| matches!(q.ask, Ask::Text(..)));
    if let Some(first) = first {
        tx.focus_when_shown(key(&first.name), false);
    }
    v.pivots.task = Some(Task::Form(Box::new(form)));
}

/// The answers to choose from in the menu of a question.
pub(super) fn answers(form: &Form, at: usize, k: &Kit, t: &ThemeTokens) -> (String, Vec<El>) {
    let Some(Question {
        name,
        ask: Ask::Pick(options),
        ..
    }) = form.questions().into_iter().nth(at)
    else {
        return (String::new(), Vec::new());
    };
    let now = form.answer(&name, &options);
    let row = |(label, answer): (String, Value)| {
        let is_on = answer == now;
        let name = name.clone();
        let choose = move |s: &mut AppState, tx: &mut Tx| {
            if let Some(form) = form_mut(s) {
                form.choose(name.clone(), answer.clone());
            }
            if let Some(v) = view_mut(s) {
                v.menu = None;
            }
            tx.settle();
        };
        MenuRow::new(label)
            .selected(is_on)
            .on_click_tx(choose)
            .build(k, t)
    };
    (key(&name), options.into_iter().map(row).collect())
}

/// The questions of the form.
pub(super) fn lines(form: &Form, menu: Option<&Menu>, k: &Kit, t: &ThemeTokens) -> Vec<El> {
    let mut out: Vec<El> = Vec::new();
    if let Some(note) = form.note() {
        out.push(hint(note, t).key("sheet-pivot-note"));
    }
    for (at, question) in form.questions().into_iter().enumerate() {
        let Question { name, label, ask } = question;
        let own = name.clone();
        let line = format!("line-{name}");
        let answer = match ask {
            Ask::Pick(options) => {
                let answer = form.answer(&name, &options);
                let shown = options.into_iter().find(|o| o.1 == answer).map(|o| o.0);
                let field = SelectTrigger::new(shown)
                    .label(&label)
                    .open(menu == Some(&Menu::Pivot(Choice::Answer(at))))
                    .on_click(move |s| open(s, Choice::Answer(at)))
                    .build(k, t)
                    .w_full()
                    .key(key(&name));
                labeled(&label, field, t)
            }
            Ask::Text(text, example) => {
                let field = FilledField::new(&form.texts[text])
                    .label(&label)
                    .placeholder(example)
                    .on_edit(move |s| {
                        let v = s.preview_ui.sheet.as_deref_mut();
                        match v.and_then(|v| v.pivots.task.as_mut()) {
                            Some(Task::Form(form)) => &mut form.texts[text],
                            _ => &mut s.preview_ui.retired_field,
                        }
                    })
                    .on_submit(finish_form)
                    .build(k, t)
                    .key(key(&name));
                labeled(&label, field, t)
            }
            Ask::Check => {
                let is_on = form.is_checked(&name);
                let toggle = move |s: &mut AppState| {
                    if let Some(form) = form_mut(s) {
                        form.set(&own, json!(!is_on));
                    }
                };
                checkbox_label(is_on, label, false, toggle, k, t)
                    .shrink()
                    .key(key(&name))
            }
        };
        out.push(col().key(line).w_full().shrink().child(answer));
    }
    out
}
