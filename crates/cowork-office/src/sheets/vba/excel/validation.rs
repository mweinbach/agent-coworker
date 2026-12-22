//! Rules for what can be typed into cells, with their messages.

use serde_json::{Value as Json, json};

use super::super::convert::{parse_number, to_text};
use super::super::eval::Args;
use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::super::value::Value;
use super::conditions::{OPERATORS, operator};
use super::{Range, Thing, no_member, object};
use crate::sheets::formula::rewrite::quote_sheet;
use crate::sheets::input::parse_date_time;
use crate::sheets::model::{Area, Validation};

/// The kinds by their number in Excel: the name in operations, and the one in the file.
const KINDS: [(&str, &str); 8] = [
    ("any", "none"),
    ("whole", "whole"),
    ("decimal", "decimal"),
    ("list", "list"),
    ("date", "date"),
    ("time", "time"),
    ("text_length", "textLength"),
    ("custom", "custom"),
];
/// What happens with other values, by its number in Excel.
const ALERTS: [&str; 3] = ["stop", "warning", "information"];

/// The rule that is being set up, whose operations can still take more.
pub struct OpenRule {
    sheet: u32,
    areas: Vec<Area>,
    places: Vec<usize>,
}

fn limit_of(formula: &str) -> Json {
    match parse_number(formula) {
        Some(number) => json!(number),
        None => json!(format!("={formula}")),
    }
}

/// Choices are written into the file as one quoted text.
fn choices(formula: &str) -> Option<&str> {
    formula.strip_prefix('"')?.strip_suffix('"')
}

fn list_of(text: &str) -> Json {
    match text.starts_with('=') {
        true => json!(text),
        false => text
            .split(',')
            .map(str::trim)
            .filter(|w| !w.is_empty())
            .collect(),
    }
}

/// The operation that makes a rule of the file again.
fn operation(rule: &Validation) -> Json {
    let kind = KINDS
        .iter()
        .find(|k| k.1 == rule.kind)
        .map_or("any", |k| k.0);
    let mut op = json!({
        "op": "validation", "type": kind, "allow_other": !rule.show_error,
        "style": rule.alert, "ignore_blank": rule.ignore_blank,
        "dropdown": !rule.hide_dropdown, "show_message": rule.show_message,
    });
    for (key, text) in [
        ("title", &rule.title),
        ("message", &rule.message),
        ("error_title", &rule.error_title),
        ("error", &rule.error),
    ] {
        if !text.is_empty() {
            op[key] = text.as_str().into();
        }
    }
    let first = rule.formula1.as_deref().unwrap_or_default();
    match kind {
        "any" => {}
        "list" => {
            op["list"] = match choices(first) {
                Some(words) => list_of(&words.replace("\"\"", "\"")),
                None => json!(format!("={first}")),
            };
        }
        "custom" => op["value"] = format!("={first}").into(),
        _ => {
            let own = OPERATORS.iter().find(|o| o.1 == rule.operator);
            op["operator"] = own.map_or("between", |o| o.0).into();
            op["value"] = limit_of(first);
            if let Some(second) = &rule.formula2 {
                op["value2"] = limit_of(second);
            }
        }
    }
    op
}

impl Machine<'_> {
    fn validation_of(&mut self, range: &Range) -> Res<Validation> {
        self.excel.book.refresh()?;
        let area = range.first()?;
        let rules = &self.excel.book.sheet(range.sheet)?.validations;
        let rule = rules
            .iter()
            .find(|v| v.areas.iter().any(|a| a.contains(area.top, area.left)));
        rule.cloned()
            .ok_or_else(|| Fault::excel("The cells have no rule for what can be typed into them."))
    }

    /// Gives cells a rule in place of the one that they have.
    fn put_rule(&mut self, range: &Range, op: &Json) -> Res<()> {
        self.excel.book.guard_part(range.sheet, "validation")?;
        let areas = range.all()?;
        let mut places = Vec::new();
        for area in &areas {
            let own = self.excel.book.name(range.sheet, *area)?;
            self.excel
                .book
                .note(json!({"op": "clear_validation", "range": own}));
            let mut op = op.clone();
            op["range"] = own.into();
            places.push(self.excel.book.note(op));
        }
        self.excel.open_rule = Some(OpenRule {
            sheet: range.sheet,
            areas,
            places,
        });
        Ok(())
    }

    /// A limit as it was typed. Dates and times are numbers in the file.
    fn typed_limit(&mut self, kind: &str, value: &Value) -> Res<Json> {
        if matches!(kind, "date" | "time") {
            let value = self.plain(value.clone())?;
            if let Value::Date(day) = value {
                return Ok(json!(day));
            }
            let date1904 = self.excel.book.model.date1904;
            let day = parse_date_time(&to_text(&value)?, date1904);
            if let Some((day, _)) = day {
                return Ok(json!(day));
            }
        }
        self.limit(value)
    }

    fn add_rule(&mut self, range: &Range, args: &Args, mut op: Json) -> Res {
        let [kind, alert, number, first, second] =
            args.bind(["type", "alertstyle", "operator", "formula1", "formula2"])?;
        if !kind.is_missing() {
            let number = usize::try_from(self.long(&kind, 0)?).ok();
            let kind = number.and_then(|i| KINDS.get(i));
            op["type"] = kind.ok_or_else(|| Fault::new(5))?.0.into();
            for key in ["list", "value", "value2", "operator"] {
                if let Json::Object(op) = &mut op {
                    op.remove(key);
                }
            }
        }
        if !alert.is_missing() {
            let at = usize::try_from(self.long(&alert, 1)? - 1).ok();
            let style = at.and_then(|i| ALERTS.get(i));
            op["style"] = (*style.ok_or_else(|| Fault::new(5))?).into();
        }
        let kind = op["type"].as_str().unwrap_or("any").to_owned();
        match kind.as_str() {
            "any" => {}
            "list" | "custom" => {
                if !first.is_missing() {
                    let text = self.text(&first)?;
                    match kind.as_str() {
                        "list" => op["list"] = list_of(&text),
                        _ => op["value"] = text.into(),
                    }
                }
            }
            _ => {
                if !number.is_missing() || op["operator"].is_null() {
                    op["operator"] = operator(self.long(&number, 1)?)?.into();
                }
                for (key, value) in [("value", &first), ("value2", &second)] {
                    if !value.is_missing() {
                        op[key] = self.typed_limit(&kind, value)?;
                    }
                }
            }
        }
        self.put_rule(range, &op)?;
        // Rules that are not possible are found now, at the line that made them.
        self.excel.book.refresh()?;
        Ok(Value::Empty)
    }

    pub(super) fn validation_get(&mut self, range: &Range, name: &str, args: &Args) -> Res {
        match name {
            "add" => return self.add_rule(range, args, json!({"op": "validation"})),
            "delete" => {
                self.excel.book.guard_part(range.sheet, "validation")?;
                for area in range.all()? {
                    let own = self.excel.book.name(range.sheet, area)?;
                    self.excel
                        .book
                        .note(json!({"op": "clear_validation", "range": own}));
                }
                return Ok(Value::Empty);
            }
            "parent" => return object(Thing::Range(range.clone())),
            _ => {}
        }
        let rule = self.validation_of(range)?;
        Ok(match name {
            "modify" => return self.add_rule(range, args, operation(&rule)),
            "type" => {
                let kind = KINDS.iter().position(|k| k.1 == rule.kind);
                kind.unwrap_or(0).into()
            }
            "operator" => {
                let own = OPERATORS.iter().position(|o| o.1 == rule.operator);
                (own.unwrap_or(0) + 1).into()
            }
            "alertstyle" => {
                let own = ALERTS.iter().position(|a| *a == rule.alert);
                (own.unwrap_or(0) + 1).into()
            }
            "formula1" | "formula2" => {
                let formula = match name {
                    "formula1" => rule.formula1,
                    _ => rule.formula2,
                };
                let formula = formula.unwrap_or_default();
                // Cells of the same sheet are read without its name.
                let own = quote_sheet(&self.excel.book.sheet(range.sheet)?.name);
                let cells = formula.strip_prefix(&own).and_then(|f| f.strip_prefix('!'));
                let is_plain = |cells: &&str| Area::parse(&cells.replace('$', "")).is_some();
                let formula = match cells.filter(is_plain) {
                    Some(cells) => cells.to_owned(),
                    None => formula,
                };
                // Choices are read without the quotes of the file.
                match (choices(&formula), parse_number(&formula)) {
                    (Some(choices), _) if rule.kind == "list" => choices.into(),
                    (_, Some(day)) if matches!(rule.kind.as_str(), "date" | "time") => {
                        (&*to_text(&Value::Date(day))?).into()
                    }
                    (_, number) if formula.is_empty() || number.is_some() => formula.into(),
                    _ => format!("={formula}").into(),
                }
            }
            "ignoreblank" => rule.ignore_blank.into(),
            "incelldropdown" => (!rule.hide_dropdown).into(),
            "showinput" => rule.show_message.into(),
            "showerror" => rule.show_error.into(),
            "inputtitle" => rule.title.into(),
            "inputmessage" => rule.message.into(),
            "errortitle" => rule.error_title.into(),
            "errormessage" => rule.error.into(),
            "imemode" => Value::Long(0),
            _ => return no_member(),
        })
    }

    pub(super) fn validation_put(&mut self, range: &Range, name: &str, value: Value) -> Res<()> {
        let (key, value): (&str, Json) = match name {
            "inputtitle" => ("title", self.text(&value)?.into()),
            "inputmessage" => ("message", self.text(&value)?.into()),
            "errortitle" => ("error_title", self.text(&value)?.into()),
            "errormessage" => ("error", self.text(&value)?.into()),
            "ignoreblank" => ("ignore_blank", self.truth(&value, true)?.into()),
            "incelldropdown" => ("dropdown", self.truth(&value, true)?.into()),
            "showinput" => ("show_message", self.truth(&value, true)?.into()),
            "showerror" => ("allow_other", (!self.truth(&value, true)?).into()),
            "imemode" => return Ok(()),
            _ => return no_member(),
        };
        let areas = range.all()?;
        let book = &self.excel.book;
        let open = self.excel.open_rule.as_ref().filter(|o| {
            let is_last = o.places.last().copied() == book.last_logged();
            is_last
                && (o.sheet, &o.areas) == (range.sheet, &areas)
                && o.places.iter().all(|at| book.is_waiting(*at))
        });
        if let Some(places) = open.map(|o| o.places.clone()) {
            for at in places {
                self.excel.book.revise(at, |op| op[key] = value.clone())?;
            }
            return Ok(());
        }
        let mut op = operation(&self.validation_of(range)?);
        op[key] = value;
        self.put_rule(range, &op)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_of_the_file_become_operations() {
        let mut rule = Validation {
            kind: "textLength".into(),
            operator: "lessThan".into(),
            formula1: Some("5".into()),
            alert: "stop".into(),
            show_error: true,
            ..Validation::default()
        };
        let op = operation(&rule);
        assert_eq!(
            (&op["type"], &op["operator"]),
            (&json!("text_length"), &json!("<"))
        );
        assert_eq!(
            (&op["value"], &op["allow_other"]),
            (&json!(5.0), &json!(false))
        );
        rule.kind = "list".into();
        rule.formula1 = Some("\"a,b\"".into());
        assert_eq!(operation(&rule)["list"], json!(["a", "b"]));
        rule.formula1 = Some("$A$1:$A$3".into());
        assert_eq!(operation(&rule)["list"], json!("=$A$1:$A$3"));
    }
}
