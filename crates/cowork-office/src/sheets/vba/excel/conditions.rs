//! Rules for what can be typed into cells, and looks that depend on their values.

use serde_json::{Map, Value as Json, json};

use super::super::convert::{parse_number, to_long};
use super::super::eval::Args;
use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::super::value::Value;
use super::{Range, Thing, color_text, no_member, object};
use crate::sheets::model::Validation;

const VALIDATIONS: [&str; 8] = [
    "",
    "whole",
    "decimal",
    "list",
    "date",
    "time",
    "text_length",
    "custom",
];
const OPERATORS: [(&str, &str); 8] = [
    ("between", "between"),
    ("not_between", "notBetween"),
    ("=", "equal"),
    ("<>", "notEqual"),
    (">", "greaterThan"),
    ("<", "lessThan"),
    (">=", "greaterThanOrEqual"),
    ("<=", "lessThanOrEqual"),
];
const ICON_SETS: [&str; 17] = [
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
];

fn operator(number: i32) -> Res<&'static str> {
    let found = usize::try_from(number - 1)
        .ok()
        .and_then(|i| OPERATORS.get(i));
    found.map(|o| o.0).ok_or_else(|| Fault::new(5))
}

impl Machine<'_> {
    /// A limit of a rule: a formula, a number, or a text.
    fn limit(&mut self, value: &Value) -> Res<Json> {
        let value = self.plain(value.clone())?;
        Ok(match &value {
            Value::Text(text) if text.starts_with('=') => json!(&**text),
            Value::Text(text) => match parse_number(text) {
                Some(number) => json!(number),
                None => json!(&**text),
            },
            value => json!(super::super::convert::to_double(value)?),
        })
    }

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

    pub(super) fn validation_get(&mut self, range: &Range, name: &str, args: &Args) -> Res {
        match name {
            "add" | "modify" => {
                let [kind, alert, operator_number, first, second] =
                    args.bind(["type", "alertstyle", "operator", "formula1", "formula2"])?;
                let number = self.long(&kind, 0)?;
                let kind = usize::try_from(number)
                    .ok()
                    .and_then(|i| VALIDATIONS.get(i));
                let kind = *kind.ok_or_else(|| Fault::new(5))?;
                let mut op = json!({"op": "validation", "type": kind});
                // A warning lets people keep what they typed.
                op["allow_other"] = (self.long(&alert, 1)? != 1).into();
                match kind {
                    // "Any value" is no rule at all.
                    "" => return self.clear_validation(range),
                    "list" => {
                        let list = self.text(&first)?;
                        op["list"] = match list.strip_prefix('=') {
                            Some(source) => json!(format!("={source}")),
                            None => list
                                .split(',')
                                .map(str::trim)
                                .filter(|w| !w.is_empty())
                                .collect(),
                        };
                    }
                    "custom" => op["value"] = self.text(&first)?.into(),
                    _ => {
                        op["operator"] = operator(self.long(&operator_number, 1)?)?.into();
                        op["value"] = self.limit(&first)?;
                        if !second.is_missing() {
                            op["value2"] = self.limit(&second)?;
                        }
                    }
                }
                for area in range.all()? {
                    let own = self.excel.book.name(range.sheet, area)?;
                    self.excel
                        .book
                        .note(json!({"op": "clear_validation", "range": own}));
                    op["range"] = own.into();
                    self.excel.book.note(op.clone());
                }
                // Rules that are not possible are found now, at the line that made them.
                self.excel.book.refresh()?;
                Ok(Value::Empty)
            }
            "delete" => self.clear_validation(range),
            "type" => {
                let rule = self.validation_of(range)?;
                let kinds = [
                    "none",
                    "whole",
                    "decimal",
                    "list",
                    "date",
                    "time",
                    "textLength",
                    "custom",
                ];
                Ok(Value::Long(
                    kinds.iter().position(|k| *k == rule.kind).unwrap_or(0) as i32,
                ))
            }
            "operator" => {
                let rule = self.validation_of(range)?;
                Ok(Value::Long(
                    OPERATORS
                        .iter()
                        .position(|o| o.1 == rule.operator)
                        .unwrap_or(0) as i32
                        + 1,
                ))
            }
            "formula1" | "formula2" => {
                let rule = self.validation_of(range)?;
                let formula = if name == "formula1" {
                    rule.formula1
                } else {
                    rule.formula2
                };
                let formula = formula.unwrap_or_default();
                // Choices are written without the quotes of the file.
                let choices = formula.strip_prefix('"').and_then(|f| f.strip_suffix('"'));
                Ok(match choices {
                    Some(choices) => choices.into(),
                    None if parse_number(&formula).is_some() => formula.into(),
                    None => format!("={formula}").into(),
                })
            }
            _ => no_member(),
        }
    }

    fn clear_validation(&mut self, range: &Range) -> Res {
        for area in range.all()? {
            let own = self.excel.book.name(range.sheet, area)?;
            self.excel
                .book
                .note(json!({"op": "clear_validation", "range": own}));
        }
        Ok(Value::Empty)
    }

    pub(super) fn validation_put(&mut self, range: &Range, name: &str, value: Value) -> Res<()> {
        match name {
            "inputmessage" => {
                let message = self.text(&value)?;
                if message.is_empty() {
                    return Ok(());
                }
                for area in range.all()? {
                    let own = self.excel.book.name(range.sheet, area)?;
                    let made = self
                        .excel
                        .book
                        .find_logged(|op| op["op"] == "validation" && op["range"] == own.as_str());
                    let at =
                        made.ok_or_else(|| Fault::excel("Add the rule before its message."))?;
                    self.excel
                        .book
                        .revise(at, |op| op["message"] = message.as_str().into())?;
                }
                Ok(())
            }
            "showerror" => {
                if !self.truth(&value, true)? {
                    self.excel
                        .note("Rules for typed values always show their message.");
                }
                Ok(())
            }
            "errormessage" | "errortitle" | "inputtitle" => {
                if !self.text(&value)?.is_empty() {
                    self.excel.note(
                        "The error messages and titles of rules for typed values were left out.",
                    );
                }
                Ok(())
            }
            "ignoreblank" | "incelldropdown" | "showinput" | "imemode" => Ok(()),
            _ => no_member(),
        }
    }

    pub(super) fn conditions_get(&mut self, range: &Range, name: &str, args: &Args) -> Res {
        let rule = match name {
            "delete" => {
                for area in range.all()? {
                    let own = self.excel.book.name(range.sheet, area)?;
                    self.excel
                        .book
                        .note(json!({"op": "clear_conditional_formats", "range": own}));
                }
                return Ok(Value::Empty);
            }
            "count" => {
                self.excel.book.refresh()?;
                let areas = range.all()?;
                let rules = &self.excel.book.sheet(range.sheet)?.conditional;
                let fits = |a: &crate::sheets::model::Area| {
                    areas.iter().any(|b| b.intersect(*a).is_some())
                };
                return Ok(rules
                    .iter()
                    .filter(|r| r.areas.iter().any(fits))
                    .count()
                    .into());
            }
            "" | "item" => {
                let [index] = args.bind(["index"])?;
                let index = self.long(&index, 0)?;
                let own = self.excel.book.name(range.sheet, range.first()?)?;
                let made = self.excel.book.all_logged(|op| {
                    op["op"] == "conditional_format" && op["range"] == own.as_str()
                });
                // The number counts all rules of the cells, and those of the macro are the last.
                let all = to_long(&self.conditions_get(range, "count", &Args::default())?)?;
                let at = index - 1 - (all - made.len() as i32).max(0);
                let found = usize::try_from(at).ok().and_then(|i| made.get(i));
                return match found {
                    Some(at) => object(Thing::Condition(*at)),
                    None => Err(Fault::with(
                        438,
                        "Macros can only change conditional formats that they added.",
                    )),
                };
            }
            "add" => self.rule(args)?,
            "addcolorscale" => {
                let [kind] = args.bind(["colorscaletype"])?;
                match self.long(&kind, 3)? {
                    2 => json!({"type": "color_scale", "colors": ["#FF7128", "#FFEF9C"]}),
                    _ => {
                        json!({"type": "color_scale", "colors": ["#F8696B", "#FFEB84", "#63BE7B"]})
                    }
                }
            }
            "adddatabar" => json!({"type": "data_bar", "color": "#638EC6"}),
            "addtop10" => json!({"type": "top", "count": 10}),
            "addaboveaverage" => json!({"type": "average"}),
            "adduniquevalues" => json!({"type": "duplicates", "unique": true}),
            "addiconsetcondition" => json!({"type": "icons", "set": "3TrafficLights1"}),
            _ => return no_member(),
        };
        let kind = rule["type"].as_str().unwrap_or_default();
        let mut op = json!({"op": "conditional_format", "rule": rule});
        if !matches!(kind, "color_scale" | "data_bar" | "icons") {
            op["format"] = json!({});
        }
        let mut at = 0;
        let areas = range.all()?;
        if areas.len() > 1 {
            return Err(Fault::excel(
                "Give a conditional format to one area at a time.",
            ));
        }
        for area in areas {
            op["range"] = self.excel.book.name(range.sheet, area)?.into();
            at = self.excel.book.note(op.clone());
        }
        object(Thing::Condition(at))
    }

    fn rule(&mut self, args: &Args) -> Res<Json> {
        let [kind, comparison, first, second, text, text_operator, ..] = args.bind([
            "type",
            "operator",
            "formula1",
            "formula2",
            "string",
            "textoperator",
            "dateoperator",
            "scopetype",
        ])?;
        Ok(match self.long(&kind, 1)? {
            1 => {
                let mut rule =
                    json!({"type": "cell", "operator": operator(self.long(&comparison, 3)?)?});
                rule["value"] = self.limit(&first)?;
                if !second.is_missing() {
                    rule["value2"] = self.limit(&second)?;
                }
                rule
            }
            2 => {
                let formula = self.text(&first)?;
                crate::sheets::formula::parse::parse(formula.trim_start_matches('=')).map_err(
                    |e| Fault::excel(format!("The formula {formula} cannot be used. {e}")),
                )?;
                json!({"type": "formula", "formula": formula})
            }
            8 => json!({"type": "duplicates", "unique": true}),
            9 => {
                let operator = match self.long(&text_operator, 0)? {
                    0 => "contains",
                    1 => "not_contains",
                    2 => "begins_with",
                    3 => "ends_with",
                    _ => return Err(Fault::new(5)),
                };
                json!({"type": "text", "operator": operator, "text": self.text(&text)?})
            }
            10 => json!({"type": "blanks"}),
            13 => json!({"type": "blanks", "filled": true}),
            12 => json!({"type": "average"}),
            16 => json!({"type": "errors"}),
            _ => {
                return Err(Fault::excel(
                    "This kind of conditional format cannot be made here.",
                ));
            }
        })
    }

    pub(super) fn condition_get(&mut self, at: usize, name: &str, args: &Args) -> Res {
        match name {
            "font" => object(Thing::ConditionFont(at)),
            "interior" => object(Thing::ConditionFill(at)),
            "colorscalecriteria" => {
                let [index] = args.bind(["index"])?;
                let index =
                    usize::try_from(self.long(&index, 1)? - 1).map_err(|_| Fault::new(9))?;
                let count = self.excel.book.logged(at)["rule"]["colors"]
                    .as_array()
                    .map_or(0, Vec::len);
                if index >= count {
                    return Err(Fault::new(9));
                }
                object(Thing::ConditionColor(at, index))
            }
            "barcolor" => object(Thing::ConditionColor(at, 0)),
            "borders" => Err(Fault::with(
                438,
                "Conditional formats cannot change borders here.",
            )),
            "setfirstpriority" | "setlastpriority" => {
                self.excel
                    .note("Conditional formats apply in the order in which the macro added them.");
                Ok(Value::Empty)
            }
            "delete" => {
                self.excel.book.revise(at, |op| *op = Json::Null)?;
                Ok(Value::Empty)
            }
            _ => no_member(),
        }
    }

    pub(super) fn condition_put(&mut self, at: usize, name: &str, value: Value) -> Res<()> {
        let value = self.plain(value)?;
        let mut put = |key: &str, new: Json| self.excel.book.revise(at, |op| op["rule"][key] = new);
        match name {
            "topbottom" => put("bottom", (to_long(&value)? == 0).into()),
            "rank" => put("count", to_long(&value)?.clamp(1, 1000).into()),
            "percent" => put("percent", super::super::convert::to_bool(&value)?.into()),
            // Unique is 0 and duplicate is 1.
            "dupeunique" => put("unique", (to_long(&value)? == 0).into()),
            "abovebelow" => match to_long(&value)? {
                0 | 2 => put("below", false.into()),
                1 | 3 => put("below", true.into()),
                _ => Err(Fault::excel(
                    "Only values above or below the average can be marked here.",
                )),
            },
            "reverseorder" => put("reverse", super::super::convert::to_bool(&value)?.into()),
            "iconset" => {
                let set = usize::try_from(to_long(&value)? - 1)
                    .ok()
                    .and_then(|i| ICON_SETS.get(i));
                put("set", (*set.ok_or_else(|| Fault::new(9))?).into())
            }
            "numberformat" => {
                let format = self.text(&value)?;
                self.excel
                    .book
                    .revise(at, |op| op["format"]["number_format"] = format.into())
            }
            "stopiftrue" | "priority" | "showicononly" | "showvalue" => Ok(()),
            _ => no_member(),
        }
    }

    pub(super) fn condition_look_put(
        &mut self,
        at: usize,
        is_fill: bool,
        name: &str,
        value: Value,
    ) -> Res<()> {
        let look = if is_fill {
            let fill = self.fill_look(name, value)?;
            fill.map(|fill| Map::from_iter([("fill".to_owned(), fill.into())]))
                .unwrap_or_default()
        } else {
            self.font_look(name, value)?
        };
        self.excel.book.revise(at, |op| {
            for (key, value) in look {
                op["format"][key] = value;
            }
        })
    }

    pub(super) fn condition_color_put(
        &mut self,
        at: usize,
        nth: usize,
        name: &str,
        value: Value,
    ) -> Res<()> {
        match name {
            "color" => {
                let color = color_text(&self.plain(value)?)?;
                self.excel.book.revise(at, |op| {
                    let rule = &mut op["rule"];
                    if rule["type"] == "data_bar" {
                        rule["color"] = color.into();
                    } else {
                        rule["colors"][nth] = color.into();
                    }
                })
            }
            // The scale goes from the lowest value to the highest.
            "type" | "value" | "tintandshade" => Ok(()),
            _ => no_member(),
        }
    }
}
