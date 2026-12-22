//! What a workbook says about itself. Who wrote it stays out of reach of macros.

use serde_json::{Map, Value as Json, json};

use super::super::convert::{to_bool, to_double, to_long, to_text};
use super::super::eval::Args;
use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::super::value::Value;
use super::features::Feature;
use super::{Thing, from_model, no_member, object};
use crate::sheets::properties::TEXTS;

/// What Type says about a property.
fn kind_of(value: &Value) -> i32 {
    match value {
        Value::Bool(_) => 2,
        Value::Date(_) => 3,
        Value::Integer(_) | Value::Long(_) => 1,
        Value::Double(v) if v.fract() == 0.0 && v.abs() < 2e9 => 1,
        Value::Double(_) => 5,
        _ => 4,
    }
}

fn written(value: &Value) -> Res<Json> {
    Ok(match value {
        Value::Bool(v) => json!(v),
        // Dates are kept as the text that people read.
        Value::Text(_) | Value::Date(_) | Value::Empty => json!(&*to_text(value)?),
        value => {
            let number = to_double(value)?;
            match number.fract() == 0.0 && number.abs() < 2e9 {
                true => json!(number as i64),
                false => json!(number),
            }
        }
    })
}

impl Machine<'_> {
    fn property(&mut self, is_custom: bool, name: &str) -> Res<Value> {
        self.excel.book.refresh()?;
        let known = &self.excel.book.model.properties;
        if is_custom {
            let mut custom = known.custom.iter();
            let found = custom.find(|c| c.0.eq_ignore_ascii_case(name));
            return found
                .map(|c| from_model(&c.1))
                .ok_or_else(|| Fault::with(5, format!("There is no property \"{name}\".")));
        }
        let at = TEXTS.iter().position(|t| t.0 == name);
        match at {
            Some(at) => Ok(known.texts[at].as_str().into()),
            None => self.refuse("read who wrote the file and when (document properties)"),
        }
    }

    pub(super) fn properties_get(&mut self, is_custom: bool, name: &str, args: &Args) -> Res {
        let names = |m: &Self| -> Vec<String> {
            let known = &m.excel.book.model.properties;
            match is_custom {
                true => known.custom.iter().map(|c| c.0.clone()).collect(),
                false => TEXTS.iter().map(|t| t.0.to_owned()).collect(),
            }
        };
        match name {
            "count" => {
                self.excel.book.refresh()?;
                Ok(names(self).len().into())
            }
            "" | "item" => {
                let [index] = args.bind(["index"])?;
                let own = match self.plain(index)? {
                    Value::Text(text) if is_custom => text.to_string(),
                    Value::Text(text) => text.to_lowercase(),
                    index => {
                        self.excel.book.refresh()?;
                        let at = usize::try_from(to_long(&index)? - 1).ok();
                        let own = at.and_then(|i| names(self).into_iter().nth(i));
                        own.ok_or_else(|| Fault::new(9))?
                    }
                };
                // Asking for it tells whether it is there.
                self.property(is_custom, &own)?;
                object(Thing::Feature(Feature::Property(is_custom, own)))
            }
            "add" if is_custom => {
                let [own, link, kind, value, _] =
                    args.bind(["name", "linktocontent", "type", "value", "linksource"])?;
                if self.truth(&link, false)? {
                    return Err(Fault::with(
                        438,
                        "Properties cannot be linked to cells here. Give a value.",
                    ));
                }
                let own = self.text(&own)?;
                if self.property(true, &own).is_ok() {
                    return Err(Fault::excel(format!(
                        "There is a property \"{own}\" already. Change its Value."
                    )));
                }
                let value = self.plain(value)?;
                let value = match self.long(&kind, 4)? {
                    1 => Value::Long(to_long(&value)?),
                    2 => Value::Bool(to_bool(&value)?),
                    3 => Value::Date(super::super::convert::to_date(&value)?),
                    5 => Value::Double(to_double(&value)?),
                    _ => to_text(&value)?.to_string().into(),
                };
                self.set_custom(&own, written(&value)?)?;
                object(Thing::Feature(Feature::Property(true, own)))
            }
            "parent" => object(Thing::Workbook),
            _ => no_member(),
        }
    }

    fn set_custom(&mut self, name: &str, value: Json) -> Res<()> {
        // The file has the name as it was first written.
        let known = self.excel.book.model.properties.custom.iter();
        let known = known.map(|c| &c.0).find(|n| n.eq_ignore_ascii_case(name));
        let name = known.map_or(name, String::as_str);
        let custom = Map::from_iter([(name.to_owned(), value)]);
        self.excel
            .book
            .apply(json!({"op": "document_properties", "custom": custom}))
    }

    pub(super) fn property_get(&mut self, is_custom: bool, own: &str, name: &str) -> Res {
        match name {
            "" | "value" => self.property(is_custom, own),
            "name" if is_custom => Ok(own.into()),
            "name" => {
                let mut name = own.to_owned();
                // The names of these start with a capital letter in Excel.
                if let Some(first) = name.get_mut(..1) {
                    first.make_ascii_uppercase();
                }
                Ok(name.into())
            }
            "type" => Ok(Value::Long(kind_of(&self.property(is_custom, own)?))),
            "linktocontent" => Ok(Value::Bool(false)),
            "delete" if is_custom => {
                self.property(true, own)?;
                self.set_custom(own, Json::Null)?;
                Ok(Value::Empty)
            }
            _ => no_member(),
        }
    }

    pub(super) fn property_put(
        &mut self,
        is_custom: bool,
        own: &str,
        name: &str,
        value: Value,
    ) -> Res<()> {
        if !matches!(name, "" | "value") {
            return no_member();
        }
        let value = self.plain(value)?;
        if is_custom {
            return self.set_custom(own, written(&value)?);
        }
        let mut op = json!({"op": "document_properties"});
        op[own] = to_text(&value)?.to_string().into();
        self.excel.book.apply(op)
    }
}
